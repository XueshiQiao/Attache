//
//  MainViewController.swift
//  Attache
//

import Cocoa

/// The whole window: session rail on the left, the selected session's windows
/// and panes on the right.
///
/// The three levels the app exists to provide, top to bottom:
///
///     tmux session  →  a group heading in the left rail
///     tmux window   →  a row under that heading
///     tmux pane     →  a split in the content area
///
/// The first two used to be separate controls in separate halves of the window.
/// They are one list now, so this controller has one more job than it had: the
/// rail is a single view that outlives every session, and the window level it
/// draws belongs to whichever `SessionViewController` is on screen. Routing
/// those clicks is what `wireSidebar` does.
///
/// Session controllers are kept once created, so switching back to a session
/// shows content that stayed current while it was off screen — the connection
/// never detached.
///
/// The rail is a real `NSSplitViewItem` sidebar rather than a view placed by
/// hand. That is where the full-height look with the traffic lights over the
/// rail comes from, along with the divider, the drag to resize and the
/// thickness limits — all of which were previously either hand-drawn, hand
/// measured, or missing, and each of which is a thing to re-chase every time
/// AppKit changes.
@MainActor
final class MainViewController: NSSplitViewController {
    /// Every machine whose tmux this window shows — the local one first,
    /// then each `[[host]]` in file order. One `TmuxServer` each; session
    /// ids repeat across them, so everything here keys by `SessionKey`
    /// composites and only ever hands a bare `$N` to the one server it
    /// belongs to.
    ///
    /// Mutable for exactly one writer: `applyHostConfigs`, which reconciles
    /// this list with the `[[host]]` blocks whenever the settings change.
    /// Everything else still reads it as the fixed list it used to be.
    private(set) var hosts: [HostContext]
    /// The `[[host]]` problems already turned into notices, so a broken
    /// hand-written block warns once — not again on every font change, since
    /// every settings write funnels through `applyHostConfigs`. Seeded in
    /// `viewDidLoad` with what `AppDelegate` already announced at launch.
    private var noticedHostProblems = [String]()
    /// The local server. Kept as a name because a handful of features are
    /// local by nature — the startup target, the debug inspector — and
    /// reading `hosts[0]` at those sites would bury the *why*.
    var server: TmuxServer { hosts[0].server }

    private let sidebar = SessionSidebarView(frame: .zero)
    private lazy var content = Content()
    /// Keyed by tmux's `$N`, like `TmuxServer.connections`. Keyed by name, a
    /// rename read as "that session is gone" and threw the controller away —
    /// GPU surfaces, primed scrollback and the hidden-window set with it.
    private var models = [String: SessionModel]()
    /// attache-cli's agent list for each host the rail lists windows of,
    /// watched so a dot moves when its agent does. Keyed by host id; the
    /// list is kept to tell when a changed transport gave the host a new one.
    private var agentWatches = [String: (agents: HostAgents, token: HostAgentsToken)]()
    /// The route B content halves, one per session, made only while
    /// `tmuxDrawsItself` is on. Keyed the same way and for the same reason.
    ///
    /// Both maps can hold an entry for one session, and that is the design: the
    /// `SessionViewController` keeps the model the rail reads and draws nothing
    /// (`stopRendering`), while this one is what the user looks at. Splitting it
    /// that way is what lets every rail action, every shortcut and the hidden
    /// set behave identically under both — they are tmux commands, and tmux does
    /// not know which of the two is painting.
    private var embedded = [String: EmbeddedSessionViewController]()
    private var currentSessionID: String?
    private var sidebarItem: NSSplitViewItem?

    /// The right-hand rail and the thing that feeds it. Both exist whether or
    /// not the setting is on — the split item is added once and collapsed,
    /// because adding and removing a split view item at runtime re-runs the
    /// whole divider layout and loses the width the person dragged to.
    private let conversation = ConversationSidebarView(frame: .zero)
    private let conversations = ConversationController()
    /// The rail's second tool, and the container that holds the two of them
    /// behind its tab icons. The split item hosts `rail`; everything that used
    /// to measure the conversation view measures the container now, because
    /// the rail's width is the rail's whichever tool is up.
    private let gitTool = GitToolView(frame: .zero)
    /// The third tool: the window's folder as a list.
    private let filesTool = FilesToolView(frame: .zero)
    private lazy var rail = ToolRailView(conversation: conversation, git: gitTool, files: filesTool)
    private var conversationItem: NSSplitViewItem?
    private var appliedConversationWidth: CGFloat?
    private var hasPlacedConversation = false
    /// Whether the window on screen has an agent, by the same evidence the
    /// rail's content follows — so the rail never hides while claiming to have
    /// a conversation, and never shows for a window it has nothing to say
    /// about. Updated by `refreshConversation`, read by `conversationVisible`.
    private var conversationHasAgent = false
    /// The person asked to see the rail on *this* window even though it has no
    /// agent. Manual has to be able to beat automatic: without this, on a
    /// no-agent window the formula below answered hidden no matter what the
    /// switch said, so ⌘\ could be pressed any number of times and nothing on
    /// screen would move — which shipped, and is exactly how the owner lost
    /// the rail on 2026-08-02. Scoped to one window visit: switching windows
    /// clears it and hands the decision back to the standing rule.
    private var conversationManualShow = false
    /// Which window the manual wish was made on, as "session/window" ids.
    private var conversationWindowKey: String?
    /// The width the rail actually had when auto-hide took it away, so the
    /// person's own divider drag survives the hide/show cycle a window switch
    /// causes. The `conversation_width` *setting* deliberately does not track
    /// drags; before auto-hide that meant a drag lasted until relaunch, and
    /// resetting on every window switch would have shortened that to seconds.
    private var preservedConversationWidth: CGFloat?
    /// The rail toggle, at the session rail's top-right on the traffic lights'
    /// line. It used to end the fold pair's cluster in the content half's
    /// title band; the band went when panes became cards (an HTML mock-up
    /// round on 2026-10-24), and the toggle moved to the one strip of chrome
    /// that is always on screen — the session rail cannot collapse.
    private let conversationToggle = RailButton()
    /// The toggle sits on the traffic lights' centre line, which is the
    /// system's to place; `viewDidLayout` reads it off the close button.
    private var toggleCenterY: NSLayoutConstraint?
    private var railCollapseObservation: NSKeyValueObservation?

    /// The one place "should the rail be on screen" is decided. The setting is
    /// the master switch; on top of it, a window with no agent hides the rail
    /// unless the person has turned that behaviour off — or is overriding it
    /// for the window they are looking at.
    private var conversationVisible: Bool {
        conversationManualShow
            || (AppSettings.showsConversation
                && (conversationHasAgent || !AppSettings.hidesConversationWithoutAgent
                    // The no-agent rule is about the *conversation* having
                    // nothing to say. With the Git tool up the rail is showing
                    // a repository, which a window has whether or not an agent
                    // is in it — hiding it would end lazygit mid-look.
                    // The same holds for the Files tool: a window has a
                    // folder whether or not an agent is in it.
                    || rail.activeTool == .git || rail.activeTool == .files))
    }

    /// What the View menu's checkmark and the corner toggle read: the rail as
    /// it actually is on screen, not what `conversationVisible` computes. The
    /// two disagree after the person drags the divider shut — the item
    /// collapses, the rule still answers "visible", and a toggle branching on
    /// the rule spends its first click hiding a rail that is already gone
    /// (Codex review, 2026-08-02).
    var isConversationRailVisible: Bool { !(conversationItem?.isCollapsed ?? true) }

    /// One entry for the corner button, ⌘\ and the View menu item.
    ///
    /// Hiding is a standing choice and writes the setting off. Showing writes
    /// it on *and* raises the per-window override, so the click always
    /// produces a rail — on a window with no agent it opens onto the
    /// placeholder rather than silently losing to the auto-hide rule.
    func toggleConversationRail() {
        if isConversationRailVisible {
            conversationManualShow = false
            AppSettings.showsConversation = false
        } else {
            AppSettings.showsConversation = true
            conversationManualShow = true
        }
        AppSettings.notifyChanged()
    }

    @objc private func conversationToggleClicked() {
        toggleConversationRail()
    }


    private func applyBandTheme() {
        let bandTint = ChromeTheme.current.faintText
        // Brighter while the rail is up, so the toggle says which way it will
        // go without a second glyph.
        conversationToggle.contentTintColor = isConversationRailVisible
            ? ChromeTheme.current.mutedText : bandTint
    }

    /// Driven off the split item's *actual* collapsed state, via KVO, rather
    /// than off the visibility rule — a divider drag collapses the item
    /// without any code of ours running, and fold buttons floating over the
    /// terminal would act on a list nobody can see. They also go when the
    /// rail is showing only a placeholder: there are no turns to fold.
    private func syncBandButtons() {
        // The Git tool up means the conversation the fold pair acts on is not
        // on screen, and buttons that mutate what nobody can see read as
        // broken (Codex review, 2026-08-03).
        let foldable = isConversationRailVisible
            && rail.activeTool == .conversation
            && !(conversations.conversation?.isEmpty ?? true)
        rail.showFoldButtons(foldable)
        applyBandTheme()
    }

    /// The repositories behind the rail's rows live on `HostContext` now —
    /// one service per machine, because the caches are keyed by path and
    /// paths collide across machines by design. This accessor answers for
    /// the session on screen, which is what the Git tool follows.
    private var currentGitStatus: GitStatusService? {
        currentSessionID.flatMap { host(ofComposite: $0) }?.gitStatus
    }
    /// The rail width this controller last placed the divider at. Not the
    /// rail's current width, which the user is free to drag.
    private var appliedSidebarWidth: CGFloat?
    private var settingsObserver: NSObjectProtocol?
    private var occlusionObserver: NSObjectProtocol?
    private var appearanceObservation: NSKeyValueObservation?
    private let aiQuotaService = AIQuotaService()
    private let desktopCalls = DesktopCallServer()

    var onStatusChange: ((String) -> Void)?

    init(hosts: [HostContext]) {
        precondition(hosts.first?.isLocal == true, "hosts[0] must be the local machine")
        self.hosts = hosts
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) { fatalError("not supported") }

    /// The session on screen, as state and commands rather than as a view.
    var currentSession: SessionModel? {
        guard let currentSessionID else { return nil }
        return models[currentSessionID]
    }

    /// The content half the user is actually looking at, for the shortcuts that
    /// address "the pane with the keyboard". `currentSession` answers with the
    /// half that holds the model, which under `tmuxDrawsItself` is not the one
    /// on screen — the difference is why ⌘Z stopped working after the switch.
    var currentEmbedded: EmbeddedSessionViewController? {
        guard let currentSessionID else { return nil }
        return embedded[currentSessionID]
    }

    // MARK: - Host resolution

    /// The composite ids everything in this file keys by, in rail order.
    private var allSessionIDs: [String] {
        hosts.flatMap { host in
            host.server.sessionIDs.map { SessionKey(host: host.id, session: $0).composite }
        }
    }

    private func host(id: String) -> HostContext? {
        hosts.first { $0.id == id }
    }

    private func host(ofComposite id: String) -> HostContext? {
        SessionKey(composite: id).flatMap { key in hosts.first { $0.id == key.host } }
    }

    /// Renaming a window names the pane it is named after, through
    /// attache-cli — the rule every client follows, so the phone and the TUI
    /// show the new name too. An empty name gives the title back.
    private func renamePane(ofWindow windowID: String, inSession session: String, to name: String) {
        guard let host = host(ofComposite: session), let connection = connection(id: session) else { return }
        let pane = watchedAgents(on: host).agent(inWindow: windowID)?.pane
            ?? connection.activePaneByWindow[windowID]
        guard let pane, let argv = WindowName.renameArguments(pane: pane, name: name) else {
            showStatus("Can't rename this window", detail: "tmux has not said which pane it shows yet")
            return
        }
        let link = AttacheCliLink(transport: host.transport)
        AttacheCliInstaller.shared.ensure(link) { [weak self, weak connection] outcome in
            guard case .ready = outcome else {
                self?.showStatus("Can't rename this window", detail: "attache-cli is not installed on that host")
                return
            }
            link.run(argv) { lines in
                if let why = WindowName.refusal(lines) {
                    self?.showStatus("Can't rename this window", detail: why)
                    return
                }
                connection?.rereadName(pane: pane)
            }
        }
    }

    /// The one door from a composite id to a live connection. Splitting and
    /// routing happens here and nowhere else, so a bare `$N` can never be
    /// asked of the wrong machine's server.
    private func connection(id: String) -> TmuxSessionConnection? {
        guard let key = SessionKey(composite: id) else { return nil }
        return host(id: key.host)?.server.connection(id: key.session)
    }

    /// A local `$N` as the composite the dictionaries use — the inspector's
    /// routes and the startup target speak bare local ids.
    private func localComposite(_ session: String) -> String {
        SessionKey(host: HostContext.localID, session: session).composite
    }

    /// Run a Quick Action against the session on screen.
    ///
    /// The connection rather than `currentSession`: that one is a *view*
    /// controller, and with `tmuxDrawsItself` on it is not the half being
    /// looked at. What a session-level command addresses is the session.
    func run(quickAction: QuickAction) {
        guard let currentSessionID, let connection = connection(id: currentSessionID) else {
            showStatus("No session", detail: "Quick Actions need a session on screen")
            return
        }
        connection.runUserCommand(quickAction.command)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.wantsLayer = true
        removeDividerLine()
        installSidebar()

        // The system flipping between light and dark is the input "follow
        // system" runs on, and nothing is stored for it — so it takes the same
        // path a settings change does, but only when it actually selects a
        // different scheme. Observed on the application rather than through a
        // view subclass: `viewDidChangeEffectiveAppearance` exists only on
        // `NSView`, and the app no longer owns the view at the root of the
        // window — the split view controller does.
        appearanceObservation = NSApp.observe(\.effectiveAppearance) { _, _ in
            Task { @MainActor in AppSettings.notifyIfAppearanceSelectsAnotherTheme() }
        }

        wireSidebar()

        conversations.makeProviders = { [weak self] hostID in
            guard let host = self?.host(id: hostID) else { return [] }
            if host.isLocal { return [ClaudeCodeConversationProvider()] }
            guard let helper = host.helper else { return [] }
            return [ClaudeCodeConversationProvider(remoteHostID: host.id, helper: helper)]
        }

        applyPaneColours()
        for host in hosts {
            wire(host)
            host.start()
        }
        // What launch already said about broken blocks must not be said again
        // by the first settings change that comes through.
        noticedHostProblems = AppSettings.hosts.problems

        settingsObserver = NotificationCenter.default.addObserver(
            forName: AppSettings.didChange, object: nil, queue: .main
        ) { [weak self] _ in
            guard let controller = self else { return }
            Task { @MainActor in controller.applySettings() }
        }

        observeReturningToTheApp()
        observeWindowVisibility()
        for host in hosts { host.gitStatus.applySettings() }
    }

    /// Stop reading repositories while nobody can see the answer.
    ///
    /// A `git status` is 82ms of process spawn and the rail refreshes on a
    /// timer; behind another window, or on another Space, that is a laptop
    /// running `git` all day to draw something nobody is looking at. Occlusion
    /// rather than key window: the app losing focus while its window is still
    /// visible beside a browser is exactly when a row's Git state is worth
    /// keeping current.
    private func observeWindowVisibility() {
        occlusionObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeOcclusionStateNotification,
            object: nil, queue: .main
        ) { [weak self] notification in
            guard let window = notification.object as? NSWindow else { return }
            Task { @MainActor in
                guard let self, window === self.view.window else { return }
                let hidden = !window.occlusionState.contains(.visible)
                // The pane capture the screen strategy runs is the same kind
                // of work for the same nobody.
                for host in self.hosts {
                    host.gitStatus.setPaused(hidden)
                    host.cacheStatus.setPaused(hidden)
                    for id in host.server.sessionIDs {
                        host.server.connection(id: id)?.setPaused(hidden)
                    }
                }
            }
        }
    }

    /// The window's blur has to wait for the window.
    ///
    /// `applyBackdropSettings` runs from `viewDidLoad`, where `view.window` is
    /// still nil — the blur is set on a window by number, so at that point
    /// there is nothing to set it on. Every later route (a settings change, a
    /// style switch) has a window by definition; this is the first paint.
    override func viewDidAppear() {
        super.viewDidAppear()
        applyBackdropBlur(radius: WindowGlass.resolved().blurRadius)
        TmuxLog.lifecycle(
            "window-server blur \(WindowServerBlur.isAvailable ? "available" : "UNAVAILABLE")"
                + ", radius \(Int(WindowGlass.resolved().blurRadius))"
        )
    }

    deinit {
        if let settingsObserver { NotificationCenter.default.removeObserver(settingsObserver) }
        for observer in returnObservers { NotificationCenter.default.removeObserver(observer) }
    }

    private var returnObservers = [NSObjectProtocol]()

    /// Take the window size back whenever the user comes back to this app.
    ///
    /// This is the one thing tmux cannot tell the app, and the reason the size
    /// mechanism was ineffective in the case it was written for. tmux's default
    /// `window-size latest` sizes a session's windows to whichever client had
    /// the most recent activity, so attaching an ordinary terminal to the same
    /// session and typing in it hands that terminal the size — and the app then
    /// draws tmux's smaller layout inside its own larger window, leaving the
    /// dead space below and to the right of the panes that this presents as.
    ///
    /// A real terminal recovers from that by *being* used: keystrokes from an
    /// attached client are activity, so switching to it makes it the latest and
    /// tmux reflows. This app never gets there. Its keystrokes go out as
    /// `send-keys` commands rather than as client input, and — the part that
    /// made the existing fix inert — `reclaimWindowSizeIfTaken` was reachable
    /// only from `syncWithModel`, which runs on tmux's structural
    /// notifications. Coming back to a window produces none: measured, the app
    /// regaining focus generates nothing at all on the control stream. So the
    /// only moment at which the app could act was a moment it was never told
    /// about.
    ///
    /// Both notifications, because they answer different questions and either
    /// one alone leaves a real gap. `didBecomeActive` fires when the app is
    /// brought forward from another application — the case in the report — but
    /// not when the user moves between two windows of this app. `didBecomeKey`
    /// fires for that, and also when the app is activated by clicking its
    /// window. Asking twice costs nothing: the size is compared against tmux's
    /// before anything is sent, so a redundant call returns without a command.
    private func observeReturningToTheApp() {
        for name in [NSApplication.didBecomeActiveNotification, NSWindow.didBecomeKeyNotification] {
            returnObservers.append(NotificationCenter.default.addObserver(
                forName: name, object: nil, queue: .main
            ) { [weak self] _ in
                self?.setNeedsWindowSizeReclaim()
                // A project saved on the phone, or by hand, while the app
                // was in the background: read before a menu asks.
                if let session = self?.currentSessionID { _ = self?.savedProjects(forSession: session) }
            })
        }
    }

    private var reclaimScheduled = false

    /// Coalesce to one reclaim per return, and decide from the state that has
    /// settled rather than from the notification.
    ///
    /// One click on the app's icon delivers *both* notifications, and acting on
    /// each sent two `switch-client` + `refresh-client` pairs for a single
    /// user action — observed in the log, two attempts 13ms apart. Neither
    /// notification is the wrong one to listen to, so the fix is to treat both
    /// as the same request rather than to drop one.
    ///
    /// Deferring also fixes what filtering on the notification could not.
    /// `didBecomeActive` carries no window, so a settings window in front would
    /// still have asked for a reclaim of a terminal window the user never
    /// returned to — resizing a session shared with another terminal for
    /// nobody's benefit. And filtering `didBecomeKey` on the window identity is
    /// unreliable at the moment it arrives, because key status is still moving.
    /// By the next turn it has stopped, so `isKeyWindow` can simply be asked.
    private func setNeedsWindowSizeReclaim() {
        guard !reclaimScheduled else { return }
        reclaimScheduled = true
        Task { @MainActor [weak self] in
            self?.reclaimScheduled = false
            self?.reclaimWindowSizeForShownSession()
        }
    }

    /// Only the session on screen, only once it really has a window, and only
    /// when that window is the one the user is looking at.
    ///
    /// A session the user is not looking at has no business arguing about a size
    /// that describes a window showing something else — the same reason
    /// `syncWithModel` guards its own call this way. The key-window test is the
    /// stronger version of that for this trigger: the terminal window being
    /// *attached* is not the same as it being the window that just came forward.
    private func reclaimWindowSizeForShownSession() {
        guard let controller = currentSession, view.window?.isKeyWindow == true else { return }
        controller.connection.reclaimWindowSizeIfTaken(isUserReturning: true)
    }

    /// The rail's clicks, both levels of them.
    ///
    /// Session-level ones go to the server. Window-level ones go to the
    /// controller of the session the *rows* belonged to, which the rail hands
    /// over with every callback — deliberately not `currentSession`. The rail
    /// stops rebuilding while a rename field is open or a drag is in flight, so
    /// those rows can outlive a session switch: a drag blocks other clicks but
    /// not ⌃⌘2, and an open editor blocks nothing. Routing a reorder to the
    /// session that happens to be on screen when the mouse comes up would send
    /// `move-window -t <that session>:<index>` and move the window into it.
    ///
    /// **+** on a heading is the one action that is *supposed* to reach another
    /// session: making a window somewhere you are not looking and then not
    /// going there would leave no sign it happened, so it switches too.
    private func wireSidebar() {
        sidebar.onSelect = { [weak self] id in self?.show(sessionID: id) }
        // The footer button makes the session on the machine being looked
        // at: with the rail pointed into a remote host's block, "+ New
        // session" there is what the click plainly means.
        sidebar.onNew = { [weak self] in
            guard let self else { return }
            let target = currentSessionID.flatMap { self.host(ofComposite: $0) } ?? hosts[0]
            target.server.newSession()
        }
        sidebar.onHostRetry = { [weak self] hostID in self?.host(id: hostID)?.retry() }
        sidebar.onAddServer = { [weak self] in self?.presentAddServerSheet() }
        sidebar.onHostReconnect = { [weak self] hostID in self?.host(id: hostID)?.reconnect() }
        sidebar.onHostEdit = { [weak self] hostID in
            guard let host = self?.host(id: hostID), !host.isLocal else { return }
            (NSApp.delegate as? AppDelegate)?.showHostsSettings(selecting: host.id)
        }
        sidebar.onHostRemove = { [weak self] hostID in self?.confirmRemoveHost(id: hostID) }
        // The same detached create the footer button sends, aimed by the row
        // instead of by whatever session is on screen — it is how a freshly
        // added host, whose machine may not even have a tmux server running
        // yet, gets its first session.
        sidebar.onHostNewSession = { [weak self] hostID in
            self?.host(id: hostID)?.server.newSession()
        }
        sidebar.onRename = { [weak self] id, new in
            self?.connection(id: id)?.renameSession(to: new)
        }
        sidebar.onMoveSession = { [weak self] id, anchor in
            guard let self, let key = SessionKey(composite: id),
                  let host = self.host(id: key.host) else { return }
            let anchorSession = anchor.flatMap { SessionKey(composite: $0)?.session }
            host.server.moveSession(id: key.session, before: anchorSession)
        }

        sidebar.onNewWindow = { [weak self] id in
            guard let self, let connection = connection(id: id) else { return }
            cancelStartupTargeting()   // creating a window is a choice too, and
            // it does not necessarily change session
            connection.newWindow()
            if currentSessionID != id { show(sessionID: id) }
        }
        // Clicking a window in a session that is not the one on screen means
        // "show me that window", so it switches first. The rail can list any
        // session's windows now, which makes this reachable in a way it was not
        // when only the current session had rows.
        sidebar.onSelectWindow = { [weak self] session, id in
            guard let self else { return }
            show(sessionID: session)
            inSession(session) { $0.selectWindow(id: id) }
        }
        sidebar.onRenameWindow = { [weak self] session, id, name in
            self?.renamePane(ofWindow: id, inSession: session, to: name)
        }
        sidebar.onRestoreWindowTitle = { [weak self] session, id in
            self?.renamePane(ofWindow: id, inSession: session, to: "")
        }
        sidebar.onMoveWindow = { [weak self] from, id, to, anchor in
            guard let self else { return }
            guard from != to else {
                inSession(from) { $0.moveWindow(id: id, before: anchor) }
                return
            }
            // `move-window` is one server talking to itself; between two
            // machines there is no such command, and pretending otherwise
            // would send `-s @25` to a server holding a different `@25`.
            guard SessionKey(composite: from)?.host == SessionKey(composite: to)?.host else {
                showStatus(
                    "Windows can't move between machines",
                    detail: "tmux can only move a window within one server"
                )
                return
            }
            moveWindow(id: id, from: from, to: to, before: anchor)
        }
        sidebar.onHideWindow = { [weak self] session, id in
            // Same reason as ⌘W: hiding a row can move the selection, and it
            // is a deliberate act either way.
            self?.userIsChoosingWindow()
            self?.inSession(session) { $0.hideWindow(id) }
        }
        sidebar.onKillWindow = { [weak self] session, id in
            self?.inSession(session) { $0.confirmKillWindow(id: id) }
        }
        sidebar.onOpenWindowPath = { [weak self] session, id in
            self?.openWorkingDirectory(windowID: id, inSession: session)
        }
        sidebar.onCopyWindowPath = { [weak self] session, id in
            self?.copyWorkingDirectory(windowID: id, inSession: session)
        }
        sidebar.onRestoreHidden = { [weak self] session in
            self?.inSession(session) { $0.restoreHiddenWindows() }
        }
        sidebar.projects = { [weak self] session in self?.savedProjects(forSession: session) ?? [] }
        sidebar.onSaveWindowAsProject = { [weak self] session, window in
            self?.saveWindowAsProject(windowID: window, inSession: session)
        }
        sidebar.onOpenProject = { [weak self] session, id in
            self?.openProject(id: id, inSession: session)
        }
        sidebar.onEditProject = { [weak self] session, id in
            self?.editProject(id: id, inSession: session)
        }
        sidebar.onRemoveProject = { [weak self] session, id in
            self?.removeProject(id: id, inSession: session)
        }
        sidebar.tagList = { [weak self] session in self?.tagList(forSession: session) ?? [] }
        sidebar.onSetWindowTags = { [weak self] session, window, ids in
            self?.connection(id: session)?.setTags(windowID: window, ids: ids)
        }
        sidebar.onNewTag = { [weak self] session, window in
            self?.newTag(onWindow: window, inSession: session)
        }
        sidebar.onRenameTag = { [weak self] session, id in
            self?.renameTag(id: id, inSession: session)
        }
        sidebar.onRecolorTag = { [weak self] session, id, color in
            self?.recolorTag(id: id, color: color, inSession: session)
        }
        sidebar.onDeleteTag = { [weak self] session, id in
            self?.deleteTag(id: id, inSession: session)
        }

        aiQuotaService.onChange = { [weak self] in
            self?.refreshSidebar()
        }
        aiQuotaService.start()

        // What a client that came in over SSH may ask of this app; see
        // DesktopCallServer for why it has to be asked at all.
        desktopCalls.register("usage.refresh") { request in
            let maxAge = (request["max_age"] as? Double) ?? 240
            return await AIQuotaService.refreshOnDemand(maxAge: maxAge)
        }
        desktopCalls.register("ping") { _ in
            ["ok": true, "app": "Attache", "version": Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "?"]
        }
        desktopCalls.start()
    }

    // MARK: - Host management

    /// The Add Server sheet, over this window. Saving is the sheet's own
    /// job; a successful save notifies settings and `applyHostConfigs`
    /// connects — the sheet never touches a connection itself.
    private func presentAddServerSheet() {
        guard presentedViewControllers?.contains(where: { $0 is AddServerSheetController }) != true
        else { return }
        presentAsSheet(AddServerSheetController())
    }

    /// Remove a `[[host]]` after the person has read what that means. The
    /// deletion is of *this app's* configuration: the wording says so
    /// plainly, because "remove host" could be read as reaching over ssh,
    /// and nothing here does.
    private func confirmRemoveHost(id: String) {
        guard let host = host(id: id), !host.isLocal, let window = view.window else { return }
        let alert = NSAlert()
        alert.messageText = "Remove \(host.displayName) from Attaché?"
        alert.informativeText =
            "This disconnects Attaché from \(host.displayName) and deletes its [[host]] block "
            + "from ~/.config/attache.toml.\n\ntmux on \(host.displayName) keeps running — every "
            + "session, window and agent there is untouched, and adding the host back shows "
            + "them again."
        alert.alertStyle = .warning
        alert.addButton(withTitle: "Remove Host")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { response in
            guard response == .alertFirstButtonReturn else { return }
            if let refused = AppSettings.removeHost(named: id) {
                DiagnosticsCenter.shared.notice(AppNotice(
                    severity: .error,
                    title: "Could not remove \(id)",
                    body: refused
                ))
            }
        }
    }

    /// Move a window out of one session and into another.
    ///
    /// This is the one drag that is not a reorder: the window leaves its
    /// session, and two things follow from that.
    ///
    /// The command goes out on the **destination's** connection, because `-t` is
    /// session-relative and resolves through that connection's `sessionTarget`.
    /// The source connection is not involved at all — `-s @25` names the window
    /// by an id that is unique across the whole server, which is the same
    /// property that makes every other command here safe to target by id.
    ///
    /// And tmux destroys a session the moment its last window leaves, so
    /// dragging the only window out of a session deletes that session. Nothing
    /// running dies — the window and its panes arrive intact on the other side —
    /// but the session, its name and anything set on it are gone, and any other
    /// client attached to it is detached. That is not something to do silently
    /// on a drag that could have been a slip, so it asks first.
    private func moveWindow(id: String, from: String, to: String, before anchor: String?) {
        guard let source = connection(id: from),
              connection(id: to) != nil else { return }

        // tmux's window list, not the rail's rows: a session with one visible
        // window and two hidden ones survives the move, and counting rows would
        // put a warning in front of the user that is simply not true.
        let emptied = source.windows.count == 1 && source.windows.first?.id == id

        // Whether this is the window on screen, decided before anything is
        // sent. If it is, the app goes with it — see `send`.
        let following = from == currentSessionID && id == source.activeWindowID

        // On the next turn, so the drag has finished unwinding before a modal
        // spins its own event loop inside it. The command is built from ids and
        // an index captured at drop time, so it does not matter that the rail
        // rebuilds behind the alert.
        guard !emptied else {
            DispatchQueue.main.async { [weak self] in
                guard let self, confirmMoveEmptying(session: from, into: to) else { return }
                // Re-checked after the human, not before: the sentence they
                // agreed to named this session, and `move-window -s @25` takes
                // the window from wherever it is by the time it runs. Another
                // client moving it away while the alert was open would turn a
                // confirmed "empty this session" into a move out of a session
                // nobody was asked about.
                guard let source = connection(id: from), source.holds(windowID: id) else {
                    TmuxLog.lifecycle(
                        "not moving \(id) — it left \(describe(from)) while the confirmation"
                            + " was open",
                        session: describe(from)
                    )
                    return
                }
                send(id: id, from: from, to: to, before: anchor,
                     emptying: true, following: following)
            }
            return
        }
        send(id: id, from: from, to: to, before: anchor,
             emptying: false, following: following)
    }

    /// Issue the move, and go with the window when it is the one being looked
    /// at.
    ///
    /// Following is not the app deciding to navigate: dragging the row you are
    /// reading is a request to keep reading it, and leaving the user behind in
    /// the session they just emptied — or on some other window of it — is the
    /// screen doing something they did not ask for. So the destination is told
    /// to select the window, and the app shows that session.
    ///
    /// `select-window` is deliberate here and deliberately absent everywhere
    /// else in this file. `-d` is what stops an ordinary cross-session drop
    /// from yanking the destination's current window away from whoever else is
    /// attached there; sending it back only for the followed case keeps that
    /// true for every other drop.
    private func send(
        id: String, from: String, to: String,
        before anchor: String?, emptying: Bool, following: Bool
    ) {
        guard let destination = connection(id: to) else { return }
        TmuxLog.lifecycle(
            "moving window \(id) from \(describe(from)) into \(describe(to))"
                + (emptying ? " — \(describe(from)) has no other window and tmux will destroy it" : "")
                + (following ? " — it is the window on screen, so the app follows it" : ""),
            session: describe(from)
        )

        // Nothing follows a move that was never issued. A destination whose
        // connection has not yet learned its session id refuses every
        // session-relative command, and switching the app to it anyway would
        // leave the window where it was while the screen moved on — the app
        // showing something tmux was never told to do.
        guard destination.moveWindow(id: id, before: anchor) else {
            TmuxLog.lifecycle(
                "the move was not sent — \(describe(to)) has no free index above its"
                    + " windows; staying put",
                session: describe(to)
            )
            return
        }

        if !emptying, let sourceSession = SessionKey(composite: from)?.session {
            destination.renumberWindows(inSession: sourceSession)
        }

        guard following else { return }
        // Down the destination's own pipe, after its move, so tmux runs them in
        // that order. Selecting before the window has arrived would name a
        // window that is not in this session yet.
        destination.selectWindow(id: id)
        show(sessionID: to)
    }

    /// Asked before a move that will take a session with it. Same shape as the
    /// kill confirmation, deliberately: both are "there is no undo for this".
    private func confirmMoveEmptying(session: String, into destination: String) -> Bool {
        // Names, because this is the one place a session is described to a
        // human. Everything around it is ids.
        let session = describe(session)
        let destination = describe(destination)
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = "Move the last window out of \(session)?"
        alert.informativeText =
            "tmux destroys a session when its last window leaves, so \(session) will be gone —"
                + " with its name, its options, and any other terminal attached to it."
                + "\nNothing running ends: the window and its panes arrive in \(destination)."
        alert.addButton(withTitle: "Move")
        alert.addButton(withTitle: "Cancel")

        TmuxLog.destructive(
            "confirmation shown for emptying \(session) by moving its last window to \(destination)",
            session: session
        )
        guard alert.runModal() == .alertFirstButtonReturn else {
            TmuxLog.lifecycle("move cancelled — \(session) keeps its last window", session: session)
            return false
        }
        return true
    }

    /// Run a window-level action against the session it was aimed at, making
    /// that session's controller if this is the first time anything has needed
    /// one.
    ///
    /// Creating it here is not an optimisation, it is the fix for a real gap:
    /// the rail lists the windows of every session it has open, so hiding,
    /// renaming or killing a window in a session that has never been *shown* is
    /// an ordinary thing to do — and a controller is what owns the hidden set
    /// and the kill confirmation. Before this, those clicks reached a nil
    /// lookup and vanished, leaving nothing but a log line.
    ///
    /// The lookup can still miss, and that is what the log line is for: a
    /// session killed from another terminal between the rail drawing its rows
    /// and the user clicking one. It can no longer miss because of a *rename* —
    /// `$17` is what everything here is keyed by, and tmux never reuses one.
    private func inSession(_ id: String, _ action: (SessionModel) -> Void) {
        guard let controller = model(forSessionID: id) else {
            TmuxLog.lifecycle(
                "dropping a window action aimed at \(id) — the server has no connection"
                    + " for it, so the session is gone",
                session: id
            )
            return
        }
        action(controller)
    }

    // MARK: - Window tags

    private func tagStore(forSession session: String) -> HostTags? {
        host(ofComposite: session).map { HostTags.shared(for: $0.transport) }
    }

    /// The list a menu is built from: what was last read, with a fresh read
    /// started too. A change on another client normally arrives through
    /// `@attache_tags_rev`, but attache-cli sets that on the default tmux
    /// socket only, so on a `tmux_socket` server opening the menu is what
    /// notices it.
    func tagList(forSession session: String) -> [WindowTag] {
        guard let store = tagStore(forSession: session) else { return [] }
        store.refresh()
        return store.tags
    }

    /// Makes the tag and, once attache-cli has confirmed it, puts it on the
    /// window. A refused name (one already taken) says why.
    private func newTag(onWindow window: String, inSession session: String) {
        guard let store = tagStore(forSession: session), let entered = TagForm.askNew() else { return }
        store.save(id: nil, name: entered.name, color: entered.color) { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let failure):
                showStatus("Tag not created", detail: failure.message)
            case .success(let tag):
                guard let connection = connection(id: session) else { return }
                let carried = connection.tagsByWindow[window] ?? []
                let wanted = Set(carried + [tag.id])
                let ordered = store.tags.map(\.id).filter(wanted.contains)
                connection.setTags(windowID: window, ids: ordered)
            }
        }
    }

    private func renameTag(id: String, inSession session: String) {
        guard let store = tagStore(forSession: session), let tag = store.tag(id: id),
              let name = TagForm.askRename(tag.name) else { return }
        store.save(id: id, name: name, color: tag.color) { [weak self] result in
            if case .failure(let failure) = result {
                self?.showStatus("Tag not renamed", detail: failure.message)
            }
        }
    }

    private func recolorTag(id: String, color: String, inSession session: String) {
        guard let store = tagStore(forSession: session), let tag = store.tag(id: id),
              tag.color != color else { return }
        store.save(id: id, name: tag.name, color: color) { [weak self] result in
            if case .failure(let failure) = result {
                self?.showStatus("Tag color not changed", detail: failure.message)
            }
        }
    }

    /// Asks first, and says how many windows lose the tag: attache-cli takes
    /// it off every window on the host's default tmux server, and there is no
    /// undo. The windows themselves are untouched.
    private func deleteTag(id: String, inSession session: String) {
        guard let store = tagStore(forSession: session), let tag = store.tag(id: id),
              let host = host(ofComposite: session) else { return }
        let carrying = host.server.sessionIDs.reduce(0) { count, sessionID in
            let windows = host.server.connection(id: sessionID)?.tagsByWindow ?? [:]
            return count + windows.values.filter { $0.contains(id) }.count
        }
        let alert = NSAlert()
        alert.messageText = "Delete the tag “\(tag.name)”?"
        alert.informativeText = carrying == 0
            ? "No window carries it. The windows themselves are not affected."
            : "It comes off the \(carrying == 1 ? "window" : "\(carrying) windows") that carry it."
                + " The windows themselves are not affected."
        alert.addButton(withTitle: "Delete Tag")
        alert.addButton(withTitle: "Cancel")
        alert.buttons.first?.hasDestructiveAction = true
        guard alert.runModal() == .alertFirstButtonReturn else { return }
        store.remove(id: id) { [weak self] result in
            if case .failure(let failure) = result {
                self?.showStatus("Tag not deleted", detail: failure.message)
            }
        }
    }

    // MARK: - Saved projects

    private func projectStore(forSession session: String) -> HostProjects? {
        host(ofComposite: session).map { HostProjects.shared(for: $0.transport) }
    }

    /// The list a menu is built from: what was last read, with a fresh read
    /// started for the next menu. See `HostProjects`.
    func savedProjects(forSession session: String) -> [SavedProject] {
        guard let store = projectStore(forSession: session) else { return [] }
        store.refresh()
        return store.projects
    }

    /// The session a menu-bar item means: the one on screen.
    var currentSessionForProjects: String? { currentSessionID }

    func openProject(id: String, inSession session: String) {
        guard let key = SessionKey(composite: session),
              let store = projectStore(forSession: session) else { return }
        cancelStartupTargeting()   // opening a window is choosing one
        store.open(id: id, session: key.session) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success:
                if currentSessionID != session { show(sessionID: session) }
            case .failure(let failure):
                showStatus("Project not opened", detail: failure.message)
            }
        }
    }

    /// The menu bar's "Save Current Window": the active window of the session
    /// on screen.
    func saveCurrentWindowAsProject() {
        guard let session = currentSessionID,
              let window = connection(id: session)?.windows.first(where: \.isActive) else {
            showStatus("No window", detail: "There is no window on screen to save")
            return
        }
        saveWindowAsProject(windowID: window.id, inSession: session)
    }

    private func saveWindowAsProject(windowID: String, inSession session: String) {
        guard let store = projectStore(forSession: session) else { return }
        store.draft(window: windowID) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let draft):
                askForProject(draft, id: nil, killing: windowID, inSession: session)
            case .failure(let failure):
                showStatus("Project not saved", detail: failure.message)
            }
        }
    }

    func editProject(id: String, inSession session: String) {
        guard let saved = projectStore(forSession: session)?.projects.first(where: { $0.id == id })
        else { return }
        askForProject(
            ProjectDraft(name: saved.name, path: saved.path, command: saved.command),
            id: id, killing: nil, inSession: session
        )
    }

    /// Shows the form, saves, and — only when the person chose the button
    /// that says so, and only after attache-cli confirmed the save — kills
    /// the window. A refused save puts the form back with what was typed, so
    /// nothing is lost to a mistyped folder.
    private func askForProject(_ draft: ProjectDraft, id: String?, killing windowID: String?,
                                 inSession session: String) {
        guard let store = projectStore(forSession: session) else { return }
        let connection = connection(id: session)
        let window = windowID.flatMap { id in connection?.windows.first { $0.id == id } }
        let label = window.map { "\($0.index):\($0.name)" }
        let outcome = ProjectForm.run(
            title: id == nil ? "Save as Project" : "Edit Project", draft: draft,
            suggestions: store.commandSuggestions, killing: label
        )
        let entered: ProjectDraft
        let kill: Bool
        switch outcome {
        case .cancel: return
        case .save(let draft): (entered, kill) = (draft, false)
        case .saveAndKill(let draft): (entered, kill) = (draft, true)
        }
        if kill, let window {
            TmuxLog.destructive(
                "save-and-kill chosen for \(window.id) (\(window.index):\(window.name))",
                session: connection?.sessionName ?? session
            )
        }
        store.save(id: id, entered) { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let failure):
                let alert = NSAlert()
                alert.messageText = "The project was not saved"
                alert.informativeText = failure.message + (kill ? "\nThe window was not killed." : "")
                alert.runModal()
                askForProject(entered, id: id, killing: windowID, inSession: session)
            case .success:
                guard kill, let window, let connection else { return }
                TmuxLog.destructive(
                    "kill after saving project for \(window.id) (\(window.index):\(window.name))"
                        + " — every process in it ends",
                    session: connection.sessionName
                )
                connection.killWindow(id: window.id)
            }
        }
    }

    /// The menu bar's "Edit Commands…": the often-used commands of the host
    /// whose session is on screen. Read fresh first — the list is edited as
    /// a whole, and saving a stale one would drop a command added elsewhere.
    func editProjectCommands() {
        guard let session = currentSessionID, let store = projectStore(forSession: session) else {
            showStatus("No session", detail: "Commands are kept on a host; show one of its sessions first")
            return
        }
        store.refresh { [weak self] read in
            guard let self else { return }
            // The editor saves the whole list back. Opened on a list that
            // was not just read, or on one attache-cli cannot rewrite, a
            // Save would drop commands the person never saw.
            guard read else {
                showStatus("Commands not read", detail: "The host did not answer; nothing was changed")
                return
            }
            if let refusal = store.commandsRefusal {
                showStatus("Commands not editable here", detail: refusal)
                return
            }
            editProjectCommands(store.commands, in: store)
        }
    }

    /// A refused save puts the editor back with what was typed.
    private func editProjectCommands(_ commands: [String], in store: HostProjects) {
        guard let edited = ProjectForm.editCommands(commands) else { return }
        store.setCommands(edited) { [weak self] result in
            guard case .failure(let failure) = result else { return }
            let alert = NSAlert()
            alert.messageText = "The commands were not saved"
            alert.informativeText = failure.message
            alert.runModal()
            self?.editProjectCommands(edited, in: store)
        }
    }

    func removeProject(id: String, inSession session: String) {
        guard let store = projectStore(forSession: session),
              let saved = store.projects.first(where: { $0.id == id }) else { return }
        let alert = NSAlert()
        alert.messageText = "Remove the project “\(saved.name)”?"
        alert.informativeText = "Only the saved entry goes. The folder, and any window opened from it, stay."
        alert.addButton(withTitle: "Remove").hasDestructiveAction = true
        alert.addButton(withTitle: "Cancel")
        guard alert.runModal() == .alertFirstButtonReturn else { return }
        store.remove(id: id) { [weak self] result in
            if case .failure(let failure) = result {
                self?.showStatus("Project not removed", detail: failure.message)
            }
        }
    }

    private func openWorkingDirectory(windowID: String, inSession session: String) {
        guard let connection = connection(id: session),
              let host = host(ofComposite: session) else { return }
        connection.workingDirectory(ofWindow: windowID) { path in
            guard let path else {
                connection.showStatusMessage("Attaché: window did not report a working directory")
                return
            }
            guard host.transport.pathsAreLocal else {
                RemoteOpener.open(
                    path: path,
                    host: host.displayName,
                    destination: host.transport.ssh?.destination ?? host.displayName,
                    template: host.config?.remoteOpenCommand,
                    status: { message in connection.showStatusMessage(message) }
                )
                return
            }
            DispatchQueue.global(qos: .userInitiated).async {
                var isDirectory: ObjCBool = false
                let exists = FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory)
                DispatchQueue.main.async {
                    guard exists else {
                        connection.showStatusMessage("Attaché: no such path — \(path)")
                        return
                    }
                    if isDirectory.boolValue {
                        NSWorkspace.shared.open(URL(fileURLWithPath: path))
                    } else {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                    }
                }
            }
        }
    }

    private func copyWorkingDirectory(windowID: String, inSession session: String) {
        guard let connection = connection(id: session) else { return }
        connection.workingDirectory(ofWindow: windowID) { path in
            guard let path else {
                connection.showStatusMessage("Attaché: window did not report a working directory")
                return
            }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(path, forType: .string)
        }
    }

    /// This session's controller, made on demand. One per session for the life
    /// of the session, because it holds the pane surfaces and the hidden set.
    private func model(forSessionID id: String) -> SessionModel? {
        if let existing = models[id] { return existing }
        guard let connection = connection(id: id) else { return nil }

        let controller = SessionModel(connection: connection)
        controller.onStatusChange = { [weak self] status in self?.onStatusChange?(status) }
        // Hiding and restoring never reach tmux, so `server.onChange` — which is
        // fed by connection notifications — cannot see them. Without this the
        // row a user just hid would stay in the rail until tmux happened to say
        // something else.
        controller.onWindowsChanged = { [weak self] in self?.refreshSidebar() }
        models[id] = controller
        return controller
    }

    /// This session's route B content half, made on demand.
    ///
    /// One `tmux attach` child process per session, kept for the life of the
    /// session so switching back is instant — tmux holds the screen, so there
    /// is nothing to replay.
    private func embeddedController(forSessionID id: String) -> EmbeddedSessionViewController? {
        if let existing = embedded[id] { return existing }
        guard connection(id: id) != nil else { return nil }
        guard let model = model(forSessionID: id) else { return nil }
        guard let host = host(ofComposite: id) else { return nil }
        let controller = EmbeddedSessionViewController(
            model: model, host: host
        )
        embedded[id] = controller
        return controller
    }

    /// A session id rendered for a human — `$3 (agents)`. Used in log lines and
    /// confirmation text, and nowhere that decides anything.
    private func describe(_ id: String) -> String {
        guard let name = connection(id: id)?.sessionName else { return id }
        return "\(SessionKey(composite: id)?.session ?? id) (\(name))"
    }

    // MARK: - Chrome

    private func installSidebar() {
        // A plain item, and the reasoning has *changed* — this is not the
        // mistake AGENTS.md records, it is the fix for what that mistake had
        // been standing in front of.
        //
        // `sidebarWithViewController:` draws the rail as an inset rounded panel,
        // and that panel was correctly the design: the traffic lights belong
        // inside it, and deleting it twice to get them there was the error. But
        // on macOS 26 the panel arrives with the system's Liquid Glass
        // treatment — a bright refractive rim around the inset margin — and that
        // rim is a *third* kind of glass beside the rail's tint and the panes'.
        // It cannot be tinted, covered or switched off, because the margin it
        // lives in belongs to AppKit and to no view this app owns. Confirmed by
        // eye against a photo wallpaper: panes frosted, panel frosted and
        // deeper, and the ring around the panel something else entirely.
        //
        // Edge to edge, the rail is a view this app draws, both halves carry the
        // same material, and the whole difference between them is one tint. The
        // window already has `.fullSizeContentView`, so the content still runs
        // to the top of the window and the traffic lights float over the rail —
        // which is where the panel used to put them, and where the terminal this
        // was dialled in against puts them too.
        applyBackdropSettings()

        let sidebarItem = NSSplitViewItem(
            viewController: Hosting(view: sidebar)
        )
        // Not collapsible. Collapsing is standard sidebar behaviour and comes
        // free, but the only ways back are a toolbar button and a View menu
        // item, and this window has neither — a user who drags the divider
        // shut would have no route to the session list at all.
        sidebarItem.canCollapse = false
        sidebarItem.minimumThickness = AppSettings.sidebarWidthRange.lowerBound
        sidebarItem.maximumThickness = AppSettings.sidebarWidthRange.upperBound
        self.sidebarItem = sidebarItem
        addSplitViewItem(sidebarItem)
        addSplitViewItem(NSSplitViewItem(viewController: content))

        // The conversation rail. Same material as the session rail — the whole
        // window is one sheet of glass and a third treatment on the right would
        // read as a separate window pasted on.
        let conversationItem = NSSplitViewItem(
            viewController: Hosting(view: rail)
        )
        conversationItem.minimumThickness = AppSettings.conversationWidthRange.lowerBound
        conversationItem.maximumThickness = AppSettings.conversationWidthRange.upperBound
        // **Above the content half's 250, and this is what makes the width
        // stick.** Holding priority decides who absorbs a window resize, and
        // with all three items at the default the split view gave every new
        // point to the terminal *and* squeezed this rail down to its minimum on
        // the way. Measured: placed correctly at 400pt while the window was
        // still 700pt wide, then 280pt — the minimum — the moment the window
        // reached 1920. The terminal is the half that should grow with the
        // window; a reading column has a width that is right and stays there.
        conversationItem.holdingPriority = NSLayoutConstraint.Priority(260)
        // Collapsible, unlike the session rail, and the difference is that this
        // one has a way back: a menu item and a preference, neither of which
        // the session list has.
        conversationItem.canCollapse = true
        conversationItem.collapseBehavior = .preferResizingSplitViewWithFixedSiblings
        self.conversationItem = conversationItem
        addSplitViewItem(conversationItem)

        conversations.onChange = { [weak self] in self?.refreshConversation() }
        // A tool switch can change the visibility rule's answer (the Git
        // exemption above) as well as what the rail draws, and
        // `refreshConversation` is the one place both are decided.
        //
        // The click also raises the same per-window wish ⌘\ raises. A tab is
        // only clickable on a rail that is up, and the person just used it —
        // without this, Git → Conversation on a no-agent window left the rule
        // answering "hidden" under a rail that stayed on screen, and the two
        // disagreed until the next window switch (Codex review, 2026-08-03).
        // The next window switch clears it, like every manual wish.
        rail.onActiveToolChanged = { [weak self] in
            self?.conversationManualShow = true
            self?.refreshConversation()
        }
        // "No such path" from a link click inside the Git tool. The current
        // session's status line is where every other transient message goes.
        gitTool.onStatus = { [weak self] message in
            guard let self, let id = currentSessionID else { return }
            connection(id: id)?.showStatusMessage(message)
        }
        gitTool.onRevealRecheck = { [weak self] path in
            self?.currentGitStatus?.reresolveIfNotRepository(path)
        }

        // The rail toggle. A subview of the split view itself, which is safe
        // only because NSSplitViewController runs its split view with
        // `arrangesAllSubviews` off — checked below, because a split view that
        // *does* arrange all subviews would adopt the button as a fourth pane.
        // Added after every pane so the macOS 26 sibling overdraw (AGENTS.md)
        // cannot put a pane's backing layer over it. The fold pair that used to
        // share its cluster lives in the conversation rail's own header now
        // (`ToolRailView.showFoldButtons`), next to the tool tabs.
        assert(!splitView.arrangesAllSubviews, "the rail toggle would become a pane")
        // The toggle's tooltip is one phrasing for both states on purpose: a
        // "Hide"/"Show" pair keyed off the visibility rule says the wrong
        // word after a divider drag collapses the rail behind the rule's back.
        for (button, symbol, tip, action) in [
            (conversationToggle, "sidebar.trailing",
             "Show or hide the conversation rail (⌘\\)", #selector(conversationToggleClicked)),
        ] {
            button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: tip)
            button.imageScaling = .scaleProportionallyDown
            button.bezelStyle = .accessoryBarAction
            button.isBordered = false
            button.target = self
            button.action = action
            button.toolTip = tip
            button.translatesAutoresizingMaskIntoConstraints = false
            button.widthAnchor.constraint(equalToConstant: 24).isActive = true
            button.heightAnchor.constraint(equalToConstant: 20).isActive = true
        }
        splitView.addSubview(conversationToggle)
        let toggleY = conversationToggle.centerYAnchor.constraint(
            equalTo: view.topAnchor, constant: 14
        )
        toggleCenterY = toggleY
        NSLayoutConstraint.activate([
            toggleY,
            conversationToggle.trailingAnchor.constraint(equalTo: sidebar.trailingAnchor, constant: -8),
        ])

        // The fold pair tracks the rail's *actual* collapsed state — KVO,
        // because a divider drag collapses the item with none of our code in
        // the loop.
        railCollapseObservation = conversationItem.observe(\.isCollapsed) { [weak self] _, _ in
            MainActor.assumeIsolated {
                self?.syncBandButtons()
                // The Git tool's child dies with the rail — off screen is off
                // duty — and a divider drag collapses the item with none of
                // our code in the loop, so the KVO is where this has to live.
                self?.syncGitToolVisibility()
            }
        }
        syncBandButtons()
        // Here as well as on every settings change: `applySettings` first
        // runs when a setting *moves*, so colours applied only there leave
        // the cluster on AppKit's default tint for the whole first launch.
        // The rail's own views dodge this by theming themselves in `build()`;
        // these buttons lost that when they moved out of the rail.
        applyBandTheme()

        // No autosave name on purpose: the width is a setting, and an autosaved
        // divider position would silently outrank it after the first drag.
        appliedSidebarWidth = AppSettings.sidebarWidth
        splitView.setPosition(AppSettings.sidebarWidth, ofDividerAt: 0)
        applyConversationVisibility()
    }

    /// Show or hide the conversation rail, and put it back at the width the
    /// setting names.
    ///
    /// **The width has to be applied against a laid-out window, and that is not
    /// a detail.** Divider 1 takes a position measured from the window's left
    /// edge, so it is `width(window) - width(rail)` — and at `installSidebar`
    /// time the window has not been sized yet, so that subtraction runs against
    /// a placeholder and lands the divider somewhere arbitrary. The first
    /// build did exactly that and shipped a 400pt setting as a ~280pt rail.
    /// `viewDidLayout` re-runs it once the width is real.
    private func applyConversationVisibility() {
        guard let conversationItem else { return }
        let wanted = conversationVisible

        // Catch the width on the way down, not on the way up: the person's
        // divider drag lives only in the view's bounds, and collapsing is the
        // moment those bounds stop being real. `hasPlacedConversation` is the
        // guard that the bounds ever *were* real — the startup collapse runs
        // against a window that has not been laid out, and the placeholder
        // width it read (280pt, inside the legal range) was captured as a
        // "drag" and faithfully restored over the 400pt setting. Measured on
        // launch, 2026-08-02.
        if !wanted, !conversationItem.isCollapsed, hasPlacedConversation,
           AppSettings.conversationWidthRange.contains(conversation.bounds.width)
        {
            preservedConversationWidth = rail.bounds.width
        }
        conversationItem.isCollapsed = !wanted
        guard wanted, view.bounds.width > 200 else { return }

        let width = preservedConversationWidth ?? AppSettings.conversationWidth
        appliedConversationWidth = AppSettings.conversationWidth
        splitView.setPosition(view.bounds.width - width, ofDividerAt: 1)

        // **Believe the result, not the request.** `setPosition` is a request
        // the split view is free to clamp — against the other items' minimum
        // thicknesses, and against a window that has not reached its final
        // size. Marking the placement done regardless is what shipped a 400pt
        // setting as a 281pt rail: 281 is this item's own minimum, so the
        // request had been clamped and nothing noticed. Left unset, the next
        // layout tries again.
        hasPlacedConversation = abs(rail.bounds.width - width) < 2
        // Logged because the answer disagreed with the request twice, for two
        // different reasons, and neither showed up anywhere else. If the rail
        // is ever the wrong width again, this line says whether the request was
        // clamped or honoured and how wide the window was at the time.
        TmuxLog.lifecycle(
            "conversation rail: asked for \(Int(width))pt in a"
                + " \(Int(view.bounds.width))pt split view, got"
                + " \(Int(rail.bounds.width))pt"
                + " — \(hasPlacedConversation ? "placed" : "will retry")"
        )
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        alignToggleWithTrafficLights()
        // Until it lands, then never again — re-running it on every layout
        // would undo the person's own divider drag on each window resize, the
        // mistake `appliedSidebarWidth` exists to avoid on the other side.
        guard !hasPlacedConversation, conversationVisible else { return }
        applyConversationVisibility()
    }

    /// Put the rail toggle on the traffic lights' centre line.
    ///
    /// The lights are the system's and move with the title bar's height, so
    /// the line is read off the close button rather than assumed — the same
    /// fallback `SessionSidebarView.contentTopInset` uses to clear them.
    private func alignToggleWithTrafficLights() {
        // Same window or nothing: in full screen AppKit moves the title bar,
        // buttons included, into a separate toolbar window, and a point
        // converted out of that one means nothing in this one. The toggle
        // keeps its last line until the lights are back.
        guard let button = view.window?.standardWindowButton(.closeButton),
              let superview = button.superview,
              button.window === view.window
        else { return }
        let center = view.convert(NSPoint(x: button.frame.midX, y: button.frame.midY), from: superview)
        let fromTop = view.isFlipped ? center.y : view.bounds.height - center.y
        guard fromTop > 0, fromTop < 60 else { return }
        if toggleCenterY?.constant != fromTop { toggleCenterY?.constant = fromTop }
    }

    /// Put both halves on the same material, or on none.
    ///
    /// Both, always, and that is the point: two halves on two different system
    /// materials cannot be made to agree by tinting them, because each material
    /// decides for itself how much of the desktop it lets past.
    /// Take the line out from between the two halves.
    ///
    /// By re-classing the split view `NSSplitViewController` already built,
    /// not by supplying one — see `SeamlessSplitView` for why that second route
    /// leaves the window blank. Guarded on the class actually being a plain
    /// `NSSplitView`: if a future AppKit hands over a private subclass,
    /// re-classing would throw that subclass's behaviour away, and a visible
    /// divider is a far better outcome than a broken one.
    private func removeDividerLine() {
        guard type(of: splitView) == NSSplitView.self else {
            TmuxLog.lifecycle(
                "leaving the split view divider alone — it is a"
                    + " \(type(of: splitView)), not a plain NSSplitView"
            )
            return
        }
        object_setClass(splitView, SeamlessSplitView.self)
        // Thin rather than the pane-splitter default. `SeamlessSplitView`
        // overrides the thickness to zero regardless, so this no longer decides
        // the width of anything; it is kept because the style is also what
        // AppKit consults for the divider's other drawing, and asking for the
        // heavy pane-splitter look while claiming zero width is a contradiction
        // to leave lying around.
        splitView.dividerStyle = .thin
    }

    /// Give the zero-width divider a drag target.
    ///
    /// The strip is gone — that is what removes the two-pixel line between the
    /// halves — and a divider with no width has no place to grab. This is the
    /// documented way out: the rect AppKit *draws* stays empty while the rect it
    /// *hit-tests and sets the resize cursor over* is widened around it.
    ///
    /// 6pt straddling the boundary, not more: the panes begin immediately to
    /// the right of it, and every point claimed here is a point where a click
    /// meant for the first column of a terminal starts a resize instead.
    /// `super` is called on every path, and that is the point of the shape.
    ///
    /// `NSSplitViewController` marks this `NS_REQUIRES_SUPER`, and Swift checks
    /// only that the body *mentions* `super` somewhere — so a call reachable
    /// only from an orientation branch satisfies the compiler while never once
    /// running. This split view is vertical (measured: that is
    /// `NSSplitViewController`'s default and nothing here ever sets it), so
    /// that branch would have been dead code guarding a contract it never
    /// honoured. Found by review, not by running it.
    ///
    /// Measured 2026-07-28: `super` is a pass-through today — it returns the
    /// proposed rect untouched, and `additionalEffectiveRectOfDividerAt` is
    /// zero because this window's toolbar carries no items. Which is exactly
    /// why calling it costs nothing now, and why not calling it would stay
    /// invisible right up until a toolbar item or a tracking separator makes
    /// AppKit want a say.
    override func splitView(
        _ splitView: NSSplitView,
        effectiveRect proposedEffectiveRect: NSRect,
        forDrawnRect drawnRect: NSRect,
        ofDividerAt dividerIndex: Int
    ) -> NSRect {
        let base = super.splitView(
            splitView, effectiveRect: proposedEffectiveRect,
            forDrawnRect: drawnRect, ofDividerAt: dividerIndex
        )
        guard splitView.isVertical else { return base }
        // Union rather than replace, so whatever `super` starts contributing
        // later is added to the grab area instead of being quietly dropped.
        return base.union(drawnRect.insetBy(dx: -3, dy: 0))
    }

    private func applyBackdropSettings() {
        applyBackdropBlur(radius: WindowGlass.resolved().blurRadius)
    }

    /// Blur the desktop behind the whole window, at a radius this app chooses.
    ///
    /// Through the window server rather than through a layer filter — see
    /// `WindowServerBlur` for why a `CALayer.backgroundFilters` blur cannot do
    /// this at all once the panes are Metal.
    ///
    /// Sent even when the radius is 0, because the radius lives on the window
    /// in the window server: a style switched away from would otherwise keep
    /// blurring for the rest of the session.
    private func applyBackdropBlur(radius: CGFloat) {
        guard let window = view.window else { return }
        WindowServerBlur.apply(radius: radius, to: window)
    }

    /// Wraps a view the app already builds and owns in the view controller a
    /// split view item requires.
    private final class Hosting: NSViewController {
        private let hosted: NSView

        init(view: NSView) {
            hosted = view
            super.init(nibName: nil, bundle: nil)
        }

        @available(*, unavailable)
        required init?(coder _: NSCoder) { fatalError("not supported") }

        override func loadView() {
            let container = NSView()
            hosted.translatesAutoresizingMaskIntoConstraints = false
            container.addSubview(hosted)
            NSLayoutConstraint.activate([
                hosted.topAnchor.constraint(equalTo: container.topAnchor),
                hosted.leadingAnchor.constraint(equalTo: container.leadingAnchor),
                hosted.trailingAnchor.constraint(equalTo: container.trailingAnchor),
                hosted.bottomAnchor.constraint(equalTo: container.bottomAnchor),
            ])
            view = container
        }
    }

    /// The right-hand half, and the parent of whichever session is on screen.
    ///
    /// Its existence is not decoration. `NSSplitViewController` overrides
    /// `addChild` to mean "add another split view item", so parenting a session
    /// controller to the window's controller silently turns every session ever
    /// shown into another column — the first run of this had a 239pt content
    /// area and an empty 792pt one beside it. Session controllers are children
    /// of this instead, where `addChild` means what it says.
    private final class Content: NSViewController {
        override func loadView() {
            let view = NSView()
            view.wantsLayer = true
            self.view = view
        }

        func show(_ controller: NSViewController) {
            for child in children where child !== controller {
                child.view.removeFromSuperview()
                child.removeFromParent()
            }
            guard controller.parent !== self else { return }
            addChild(controller)
            controller.view.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(controller.view)
            NSLayoutConstraint.activate([
                controller.view.topAnchor.constraint(equalTo: view.topAnchor),
                controller.view.leadingAnchor.constraint(equalTo: view.leadingAnchor),
                controller.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
                controller.view.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            ])
        }
    }

    // MARK: - Settings

    /// The one wiring a host gets, extracted because two callers must agree:
    /// launch, and every host `applyHostConfigs` creates later.
    private func wire(_ host: HostContext) {
        host.server.onChange = { [weak self] in self?.refreshSidebar() }
        host.onStateChange = { [weak self] in self?.refreshSidebar() }
        // A repository changed under a row. Routed through the same
        // rebuild every tmux notification uses, so the rail has exactly
        // one way to be redrawn and the rebuild's own guards hold.
        host.gitStatus.onChange = { [weak self] in self?.refreshSidebar() }
        // A cache estimate changed, or its countdown crossed a minute.
        // Same single door as everything else.
        host.cacheStatus.onChange = { [weak self] in self?.refreshSidebar() }
    }

    /// Reconcile the running host list with the `[[host]]` blocks as they
    /// now stand — the piece that makes editing hosts a settings change
    /// rather than a relaunch.
    ///
    /// Diffed by name, because the name is the host's identity: sessions,
    /// caches and the rail all key by it. An unchanged block keeps its
    /// context untouched — its connections, its sessions on screen — so a
    /// font change cannot reconnect anything. A changed block retires the
    /// old context and builds a fresh one, which is the reconnect the
    /// settings UI promised; a removed block just retires. Retiring is
    /// `retire()`, not `stop()`: the shared ssh pre-flight keeps old
    /// contexts on its observer list, and an un-retired one would restart
    /// itself the next time that master came up.
    ///
    /// tmux on the other machine is never touched by any of this — retiring
    /// closes this app's connections and nothing else.
    private func applyHostConfigs() {
        let (configs, problems) = AppSettings.hosts
        // A broken block warns when it *becomes* broken, not on every pass.
        for reason in problems where !noticedHostProblems.contains(reason) {
            DiagnosticsCenter.shared.notice(AppNotice(
                severity: .warning,
                title: "A [[host]] block was skipped",
                body: "A [[host]] block in ~/.config/attache.toml \(reason)."
            ))
        }
        noticedHostProblems = problems

        var existing = [String: HostContext]()
        for host in hosts where !host.isLocal { existing[host.id] = host }

        let sshPath = AppSettings.sshPath
        var next = [hosts[0]]
        var made = [HostContext]()
        var retiring = [HostContext]()
        for config in configs {
            // Read, compare, and only then remove — a `removeValue` inside
            // the `if let` condition takes the context out even when the
            // comparison after the comma fails, and an edited host's old
            // context then never reaches the retiring list: a live
            // connection with nothing left holding it.
            if let current = existing[config.name], current.config == config {
                existing.removeValue(forKey: config.name)
                next.append(current)
                continue
            }
            if let edited = existing.removeValue(forKey: config.name) {
                retiring.append(edited)
            }
            let fresh = HostContext.remote(config: config, sshPath: sshPath)
            wire(fresh)
            made.append(fresh)
            next.append(fresh)
        }
        // Whatever is left has no block any more.
        retiring.append(contentsOf: existing.values)

        let orderChanged = !next.elementsEqual(hosts, by: { $0 === $1 })
        guard !made.isEmpty || !retiring.isEmpty || orderChanged else { return }

        // Retire before starting replacements: an edited host's old context
        // and its replacement share one ssh master, and the retired one must
        // be off the master's refcount before the fresh one counts itself in.
        for host in retiring {
            TmuxLog.lifecycle("host \(host.id) retired — its [[host]] block changed or was removed")
            host.retire()
        }
        hosts = next
        for host in made {
            TmuxLog.lifecycle("host \(host.id) added from settings — connecting")
            host.gitStatus.applySettings()
            host.start()
        }
        // Rows for retired hosts leave the rail, and their session
        // controllers go with them, through the same reconcile every tmux
        // notification uses.
        refreshSidebar()
    }

    /// One place where a settings change fans out, so the order is fixed and
    /// visible: chrome first, then each session's own terminal controller.
    ///
    /// Session controllers are per-session by construction — each owns a
    /// `TerminalController` — so a font change has to reach every one of them,
    /// not just the session on screen. A session left out would keep the old
    /// cell size and report a grid tmux disagrees with the moment it is shown.
    /// Tell every server what this app's terminal paints, so a program in a
    /// pane that asks for the background — Claude Code's `auto` theme — hears
    /// this scheme rather than tmux's guess. See `TmuxPaneColours`.
    private func applyPaneColours() {
        let colours = AppSettings.effectivePaneColours()
        for host in hosts { host.server.paneColours = colours }
    }

    private func applySettings() {
        // Logged because this is the only thing that reaches into every
        // session's terminal controller after launch, and a font change there
        // moves the cell size. If the app and tmux ever disagree on a column
        // again, the first question is how many times this ran and why.
        TmuxLog.lifecycle(
            "applying settings to \(embedded.count) session controller(s) —"
                + " theme \(ChromeTheme.current.sourceName), font"
                + " \(AppSettings.fontFamily.isEmpty ? "default" : AppSettings.fontFamily)"
                + " \(Int(AppSettings.fontSize))pt"
        )
        // Hosts first, so a host added by this very change is in `hosts`
        // before the per-host loops below hand out the new settings.
        applyHostConfigs()
        applyPaneColours()
        // Only when the *setting* moved. Comparing against the rail's current
        // width instead would undo the user's own divider drag on the next
        // theme change, which is a thing a drag-resizable sidebar must not do
        // — and dragging is one of the behaviours the split view was adopted
        // for.
        if appliedSidebarWidth != AppSettings.sidebarWidth, splitViewItems.count > 1 {
            appliedSidebarWidth = AppSettings.sidebarWidth
            splitView.setPosition(AppSettings.sidebarWidth, ofDividerAt: 0)
        }
        view.window?.backgroundColor = WindowGlass.resolved().paneFill
        applyBackdropSettings()
        // Before the rail is rebuilt, so a fetch that was just switched off
        // does not get one more turn on the way past.
        for host in hosts { host.gitStatus.applySettings() }
        // Each connection decides for itself whether to start capturing panes.
        for host in hosts {
            for id in host.server.sessionIDs { host.server.connection(id: id)?.applyAgentStateSource() }
        }
        sidebar.applyChromeTheme()
        rail.applyChromeTheme()
        applyBandTheme()
        // A moved width setting outranks the width preserved from a drag —
        // writing the number down is the stronger statement of intent — and it
        // does so even while the rail is hidden, or the preserved value
        // resurfaces over the new number on the next expansion (Codex review).
        if appliedConversationWidth != AppSettings.conversationWidth {
            preservedConversationWidth = nil
        }
        // Both the switch and the width, and the width only when the *setting*
        // moved — same rule as the session rail, so a theme change does not
        // undo a divider the person dragged.
        if conversationItem?.isCollapsed == conversationVisible
            || (conversationVisible && appliedConversationWidth != AppSettings.conversationWidth)
        {
            hasPlacedConversation = false
            applyConversationVisibility()
        }
        for controller in embedded.values { controller.applySettings() }
        for controller in embedded.values { controller.applyChromeTheme() }
        // The row height itself is a setting now, so a change to it is a
        // relayout and not only a repaint.
        refreshSidebar()
    }

    // MARK: - Sessions

    /// The host tier, or nothing: with the local machine alone the rail
    /// must look exactly as it always has, so the tier only exists once a
    /// `[[host]]` is configured.
    private func hostDescriptors() -> [SessionSidebarView.HostDescriptor] {
        guard hosts.count > 1 else { return [] }
        return hosts.map { host in
            let state: String?
            let tone: SidebarHostRow.Tone
            var canRetry = false
            switch host.state {
            case .ready:
                state = nil
                tone = .ready
            case .connecting:
                state = "connecting…"
                tone = .connecting
            case .down(let reason):
                state = reason
                tone = .down
                canRetry = true
            }
            return SessionSidebarView.HostDescriptor(
                id: host.id, name: host.displayName,
                state: state, tone: tone, canRetry: canRetry,
                isRemote: !host.isLocal
            )
        }
    }

    private func watchedAgents(on host: HostContext) -> HostAgents {
        let agents = HostAgents.shared(for: host.transport)
        if agentWatches[host.id]?.agents !== agents {
            // Later, not now: a host whose install fails says so at once,
            // and that would rebuild the rail from inside this rebuild.
            let token = agents.observe { [weak self] in
                DispatchQueue.main.async { self?.refreshSidebar() }
            }
            agentWatches[host.id] = (agents, token)
        }
        return agents
    }

    /// The host's tag list, told the newest `@attache_tags_rev` any of its
    /// sessions has reported so a change made on another client is read.
    /// Every session of a server reports the same global value; the largest
    /// stands in for a session whose report has not arrived yet.
    private func tags(on host: HostContext) -> HostTags {
        let store = HostTags.shared(for: host.transport)
        // Later, not now, for the reason `watchedAgents` gives.
        store.onChange = { [weak self] in
            DispatchQueue.main.async { self?.refreshSidebar() }
        }
        let revisions = host.server.sessionIDs.compactMap {
            host.server.connection(id: $0)?.tagRevision
        }
        store.note(revision: revisions.max { (Int($0) ?? 0) < (Int($1) ?? 0) })
        return store
    }

    private func refreshSidebar() {
        discardControllersForVanishedSessions()

        // Every session's windows, not just the one on screen: any of them can
        // be opened in the rail now. The lists are already in hand — each
        // connection stays attached whether or not its session is displayed —
        // so this costs a walk, not a round trip.
        // Collected while the entries are built and handed over in one call, so
        // the service's work list is exactly what the rail is drawing — a
        // session whose list is collapsed costs nothing, and a `git status` is
        // 82ms of process spawn that nobody would see the result of.
        var visiblePathsByHost = [String: Set<String>]()
        var watchedHosts = Set<String>()

        var entries: [SessionSidebarView.Entry] = []
        for hostContext in hosts {
            // Asked for only once the host has sessions to list: watching
            // installs attache-cli there. Whatever the agent column says,
            // because the conversation rail picks its pane from it too.
            let agents = hostContext.server.sessionIDs.isEmpty ? nil : watchedAgents(on: hostContext)
            if agents != nil { watchedHosts.insert(hostContext.id) }
            // The same condition: reading the list installs attache-cli.
            let tagStore = hostContext.server.sessionIDs.isEmpty ? nil : tags(on: hostContext)
            for session in hostContext.server.sessionIDs {
                guard let connection = hostContext.server.connection(id: session) else { continue }
                let id = SessionKey(host: hostContext.id, session: session).composite
                let hidden = models[id]?.hiddenWindowIDs ?? []
                var decorations = [String: WindowDecoration]()
                for window in connection.windows where !hidden.contains(window.id) {
                    var decoration = WindowDecoration()
                    decoration.path = connection.pathByWindow[window.id]
                    // Named whatever the agent column says: the name is the
                    // same on every client, and the phone does not have that
                    // setting.
                    let named = agents?.agent(inWindow: window.id)
                    let pane = named?.pane ?? connection.activePaneByWindow[window.id]
                    let renamed = pane.flatMap { connection.renamedTitleByPane[$0] }
                    decoration.namePane = pane
                    decoration.isRenamed = renamed != nil
                    decoration.name = WindowName.heading(
                        renamedTitle: renamed,
                        agent: named,
                        command: connection.commandByWindow[window.id],
                        windowName: window.name
                    )
                    if let tagStore, let ids = connection.tagsByWindow[window.id] {
                        decoration.tags = tagStore.resolve(ids)
                    }
                    if AppSettings.sidebarShowsAgent {
                        let row = agents?.agent(inWindow: window.id)
                        decoration.agent = row.map(AgentBadge.init(row:))
                        // Gated on the badge as well as on its own setting: the
                        // numbers belong to the agent the dot is about, so a rail
                        // with the agent column switched off has no place to put
                        // them either.
                        if AppSettings.sidebarShowsAgentStats {
                            decoration.stats = row.flatMap { connection.agentStats(forPane: $0.pane) }
                        }
                        // The cache chip rides the same toggle as the other
                        // numbers, but not the same *source*: the wrapper's
                        // transcript_path when it is there, and the pane's
                        // working directory when nothing is installed —
                        // which is the audience this exists for.
                        if AppSettings.sidebarShowsAgentStats,
                           decoration.agent?.kind == "claude"
                        {
                            let transcript = decoration.stats?.transcriptPath
                                ?? decoration.path.flatMap {
                                    hostContext.cacheStatus.transcriptPath(forWorkingDirectory: $0)
                                }
                            decoration.cache = transcript.flatMap {
                                hostContext.cacheStatus.estimate(forTranscript: $0)
                            }
                        }
                    }
                    // Each host's own service: the caches are per file
                    // system, and a remote path handed to the local service
                    // would be read off the local disk — a path that exists
                    // on both machines decorating the row with the wrong
                    // repository's numbers.
                    if AppSettings.sidebarShowsGit, let path = decoration.path {
                        visiblePathsByHost[hostContext.id, default: []].insert(path)
                        let service = hostContext.gitStatus
                        decoration.git = service.summary(forPath: path)
                        decoration.isNotARepository = service.isKnownNotARepository(path: path)
                        decoration.fetchIsLive = service.fetchIsLive(forPath: path)
                    }
                    if !decoration.isEmpty || decoration.path != nil || decoration.name != nil {
                        decorations[window.id] = decoration
                    }
                }
                entries.append(SessionSidebarView.Entry(
                    id: id,
                    host: hostContext.id,
                    // Read from the connection, which is the only thing that holds
                    // a session's current name: `%session-renamed` reaches it
                    // directly, so the rail follows a rename without a relist.
                    name: connection.sessionName,
                    hasActivity: connection.hasActivity,
                    windows: connection.windows,
                    activeWindowID: connection.activeWindowID,
                    // Only a session that has been shown has a controller, and
                    // therefore a hidden set. One that has not cannot have hidden
                    // anything, which is what the empty default says.
                    hiddenIDs: hidden,
                    decorations: decorations
                ))
            }
        }
        for host in hosts {
            host.gitStatus.setVisiblePaths(visiblePathsByHost[host.id] ?? [])
        }

        // Whatever the app was showing may have been killed elsewhere; fall
        // back to the first session rather than a blank pane. A rename no
        // longer reaches here at all — the id is unchanged, so nothing about
        // the session the app is showing has moved.
        let live = allSessionIDs
        if currentSessionID == nil || !live.contains(currentSessionID!) {
            if let first = live.first { showWithoutCancelling(sessionID: first) }
        }
        applyStartupTargetIfNeeded()

        sidebar.update(
            hosts: hostDescriptors(), entries: entries, selected: currentSessionID
        )

        // Claude's limits belong to the account, so they come only from the
        // shared AIUsageKit cache (the same file DockSidecar reads). Panes'
        // status-line snapshots are not mixed in: an idle pane keeps the
        // snapshot of whichever account it last ran under, and a merge that
        // prefers the later reset lets that old account outvote the real one.
        sidebar.showUsage(aiQuotaService.claudeUsage)

        let paneGeminiUsage = hosts.flatMap { host in
            host.server.sessionIDs.compactMap { host.server.connection(id: $0)?.geminiAccountUsage }
        }
        .reduce(nil) { AccountUsage.merged($0, $1) }
        sidebar.showGeminiUsage(
            AccountUsage.merged(aiQuotaService.geminiUsage, paneGeminiUsage)
        )
        sidebar.showGrokUsage(aiQuotaService.grokUsage)

        // A host removed, or left with no sessions, stops its watch.
        agentWatches = agentWatches.filter { watchedHosts.contains($0.key) }

        refreshConversation()
    }

    /// The pane attache-cli says speaks for a window: the one the rail's dot
    /// is about, so the conversation and its numbers are about it too.
    private func agentPane(inWindow windowID: String, ofSession composite: String) -> String? {
        host(ofComposite: composite).flatMap {
            HostAgents.shared(for: $0.transport).agent(inWindow: windowID)?.pane
        }
    }

    /// Point the conversation rail at the window on screen.
    ///
    /// Runs on the same reconcile as the session rail, which is what makes the
    /// two agree: they read the same connection, the same active window and —
    /// through `conversationEvidence(forWindow:)` — the same pane. It is called
    /// on every tmux notification, so the no-change path has to be cheap, and
    /// it is: `ConversationController.follow` compares two locators.
    /// Open on the session — and optionally the window — the person named in
    /// their settings.
    ///
    /// **The session and the window settle separately, and that is the whole
    /// shape of this.** They become knowable at different times: the session
    /// list arrives first, and a connection's *window* list is a later
    /// notification on the same control-mode stream. Treating both as one step
    /// meant that finding the session immediately concluded the window was
    /// absent — `connection.windows` is still empty at that moment — so a
    /// configured window was permanently ignored even when it existed. Found
    /// by review 2026-08-02.
    ///
    /// Both stages retry across refreshes and both give up after
    /// `startupAttemptLimit`, so a name matching nothing does not keep
    /// searching for the life of the app.
    private func applyStartupTargetIfNeeded() {
        guard !hasSettledStartupSession || !hasSettledStartupWindow else { return }
        // The startup target names sessions on the *local* server: the
        // setting predates hosts, and a name that matched on two machines
        // would be a coin toss. A host-qualified form can come later.
        guard !server.sessionIDs.isEmpty else { return }
        // **A counter each, because the phases run one after the other.** A
        // single shared count let the session phase spend the whole budget:
        // resolve on attempt 19 and the window phase is already out of
        // patience on its first look, so the window list arriving one refresh
        // later is ignored — the exact failure the two-phase split was meant to
        // remove. Found by review 2026-08-02.
        if !hasSettledStartupSession { startupSessionAttempts += 1 }
        else { startupWindowAttempts += 1 }
        let outOfPatience = (hasSettledStartupSession ? startupWindowAttempts : startupSessionAttempts)
            >= Self.startupAttemptLimit

        if !hasSettledStartupSession {
            let wanted = AppSettings.startupSession
            guard !wanted.isEmpty else {
                hasSettledStartupSession = true
                hasSettledStartupWindow = true
                return
            }
            let sessions = server.sessionIDs.compactMap { id -> (id: String, name: String)? in
                guard let connection = server.connection(id: id) else { return nil }
                return (id, connection.sessionName)
            }
            if let sessionID = StartupTarget.id(matching: wanted, in: sessions) {
                showWithoutCancelling(sessionID: localComposite(sessionID))
                // **Settle on the result, not on having asked.** `show` returns
                // early — silently — when the session's controllers do not
                // exist yet, and on the first refresh after launch they
                // routinely do not. Marking this done before checking meant one
                // failed attempt disabled the preference for the whole session,
                // and the app sat on whatever session happened to be first
                // while the log said it had matched. Same shape as the window
                // stage below: asking is not the same as arriving.
                guard currentSessionID == localComposite(sessionID) else {
                    if outOfPatience {
                        hasSettledStartupSession = true
                        hasSettledStartupWindow = true
                        TmuxLog.lifecycle("startup session: found it, but it never became showable")
                    }
                    return
                }
                hasSettledStartupSession = true
                startupSessionID = localComposite(sessionID)
            } else if outOfPatience {
                hasSettledStartupSession = true
                hasSettledStartupWindow = true
                logStartupMiss("session", StartupTarget.miss(matching: wanted, in: sessions))
            }
            return
        }

        guard !hasSettledStartupWindow else { return }
        let wanted = AppSettings.startupWindow
        guard !wanted.isEmpty,
              let sessionID = startupSessionID,
              let connection = connection(id: sessionID)
        else {
            hasSettledStartupWindow = true
            return
        }
        // **An empty window list means "not yet", not "no such window".** This
        // is the distinction the first version collapsed.
        guard !connection.windows.isEmpty else {
            if outOfPatience {
                hasSettledStartupWindow = true
                TmuxLog.lifecycle("startup window: that session never reported any windows")
            }
            return
        }

        hasSettledStartupWindow = true
        let windows = connection.windows.map { (id: $0.id, name: $0.name) }
        if let windowID = StartupTarget.id(matching: wanted, in: windows) {
            // The one part of this that changes tmux rather than only the app.
            inSession(sessionID) { $0.selectWindow(id: windowID) }
        } else {
            logStartupMiss("window", StartupTarget.miss(matching: wanted, in: windows))
        }
    }

    /// Say *why* it missed. A typo and a name shared by four windows need
    /// different fixes from the person, and one "not found" cannot tell them
    /// apart. The name itself is not logged — it is the person's own text.
    private func logStartupMiss(_ what: String, _ miss: StartupTarget.Miss) {
        switch miss {
        case .noMatch:
            TmuxLog.lifecycle("startup \(what): no match — staying on the default")
        case let .ambiguous(count):
            TmuxLog.lifecycle(
                "startup \(what): \(count) of them share that name, so it names none of"
                    + " them — staying on the default"
            )
        }
    }

    /// Stop trying to place the startup target.
    ///
    /// Called from every path where the person picks a session themselves. The
    /// first version documented this behaviour and did not implement it, so a
    /// session created or renamed after launch could still yank them away from
    /// the row they had just clicked. Found by review 2026-08-02.
    /// The person is choosing a window themselves.
    ///
    /// The window shortcuts reach `SessionModel` directly rather than coming
    /// through this controller, so there is no `show` for them to pass
    /// through. Without this, ⌘1-9 during the gap between the session and
    /// window phases picks a window that `startup_window` then replaces a
    /// moment later.
    ///
    /// **Hiding counts, and reasoning that it does not was wrong.** It looks
    /// like the opposite of picking a window, but `SessionModel.hideWindow`
    /// sends `select-window` for the next visible row — so hiding the active
    /// window moves the selection like any other choice, and leaving it out let
    /// a pending `startup_window` select the hidden window straight back and
    /// the following sync un-hide it. Caught by review 2026-08-02 after I had
    /// argued the other way.
    func userIsChoosingWindow() { cancelStartupTargeting() }

    private func cancelStartupTargeting() {
        hasSettledStartupSession = true
        hasSettledStartupWindow = true
    }

    private var hasSettledStartupSession = false
    private var hasSettledStartupWindow = false
    private var startupSessionID: String?
    private var startupSessionAttempts = 0
    private var startupWindowAttempts = 0
    private static let startupAttemptLimit = 20

    private func refreshConversation() {
        let connection = currentSessionID.flatMap { self.connection(id: $0) }
        let windowID = connection?.activeWindowID
        let agentPane = currentSessionID.flatMap { session in
            windowID.flatMap { agentPane(inWindow: $0, ofSession: session) }
        }
        let evidence = agentPane.flatMap { connection?.conversationEvidence(forPane: $0) }

        // Evidence is read before any visibility guard, because the collapsed
        // rail is exactly the one that needs to notice an agent appearing.
        let wasVisible = conversationVisible
        let windowKey = windowID.map { "\(currentSessionID ?? "")/\($0)" }
        if windowKey != conversationWindowKey {
            conversationWindowKey = windowKey
            // The manual override was about the window that was on screen
            // when it was made; a new window gets the standing rule.
            conversationManualShow = false
        }
        conversationHasAgent = evidence != nil
        if wasVisible != conversationVisible {
            hasPlacedConversation = false
            applyConversationVisibility()
        }

        // The Git tool follows the same window, by pane path rather than by
        // agent. Fed before the visibility guard on purpose: its own
        // `isRailVisible` gate is what keeps a hidden rail from doing process
        // work, and it needs current state the moment the rail comes back.
        // Everything it is fed comes from the *window's own host* — its git
        // service, its transport, its helper — so a remote repository is a
        // remote repository the whole way down.
        let currentHost = currentSessionID.flatMap { self.host(ofComposite: $0) }
        let path = windowID.flatMap { connection?.pathByWindow[$0] }
        let service = currentHost?.gitStatus
        if let path { service?.ensureRootResolved(path) }
        syncGitToolVisibility()
        gitTool.update(
            host: currentHost.map { host in
                GitToolView.HostEnv(
                    id: host.id, name: host.displayName, isLocal: host.isLocal,
                    transport: host.transport, helper: host.helper,
                    gitToolCommand: host.config?.gitToolCommand,
                    remoteOpenCommand: host.config?.remoteOpenCommand
                )
            },
            path: path,
            root: path.flatMap { service?.repositoryRoot(forPath: $0) },
            knownNotRepository: path.map { service?.isKnownNotARepository(path: $0) ?? false }
                ?? false,
            summary: path.flatMap { service?.summary(forPath: $0) }
        )

        // The Files tool follows the same window: its pin, else its shell's
        // folder. The pin closure is bound to *this* window's connection, so
        // a click lands on the window the list was showing even if another
        // has come on screen since (`wireSidebar`'s rule).
        let filesWindowKey = windowKey
        filesTool.update(
            host: currentHost.map { host in
                FilesToolView.HostEnv(
                    id: host.id, name: host.displayName, isLocal: host.isLocal,
                    transport: host.transport, helper: host.helper,
                    reachable: host.isLocal || host.state == .ready
                )
            },
            windowKey: filesWindowKey,
            folder: windowID.flatMap { connection?.filesFolder(ofWindow: $0) },
            setPin: windowID.flatMap { id in
                connection.map { connection in
                    { [weak connection] path in connection?.setFilesPin(windowID: id, path: path) ?? false }
                }
            }
        )

        // Off screen is off duty: a hidden rail keeping a transcript watcher
        // alive would re-render a conversation nobody can see on every write
        // the agent makes. `follow(nil)` is what stops the watcher — and for
        // a remote host, the 1 Hz transcript poll with it.
        guard conversationVisible else { return conversations.follow(nil, onHost: nil) }

        conversations.follow(evidence, onHost: currentHost?.id)

        let window = windowID.flatMap { id in connection?.windows.first { $0.id == id } }
        let stats = agentPane.flatMap { connection?.agentStats(forPane: $0) }
        conversation.guardLink = currentHost.map { HostAgents.shared(for: $0.transport).link }
        conversation.show(
            conversation: conversations.conversation,
            header: ConversationSidebarView.Header(
                windowName: window.map { "\($0.index): \($0.name)" },
                model: stats?.shortModel,
                cost: stats?.costText,
                contextPercent: stats?.contextPercent
            ),
            // Three different nothings, said differently, because the fix is
            // different for each: no agent at all, an agent this app cannot
            // read, or one that has not spoken yet.
            placeholder: placeholderForConversation(evidence: evidence)
        )
        // The fold pair depends on whether there are turns to fold, and this
        // is the moment that answer can change.
        syncBandButtons()
    }

    /// The Git tool's child lives exactly as long as the rail is actually on
    /// screen. Reads the split item rather than the visibility rule, because
    /// a divider drag collapses the item behind the rule's back.
    private func syncGitToolVisibility() {
        gitTool.isRailVisible = isConversationRailVisible
        filesTool.isRailVisible = isConversationRailVisible
    }

    private func placeholderForConversation(evidence: AgentPaneEvidence?) -> String {
        // Before the three ordinary nothings: a host that cannot be reached
        // is a different nothing again, with a different fix, and drawing
        // any of the others for it would be the silent blank the issue's
        // risk list names.
        if let host = currentSessionID.flatMap({ self.host(ofComposite: $0) }),
           !host.isLocal, host.state != .ready
        {
            return "Can't reach \(host.displayName) right now."
        }
        guard let evidence else {
            return "No agent is running in this window."
        }
        if conversations.conversation == nil {
            let name = evidence.kind.isEmpty ? "The agent here" : evidence.kind
            return "\(name) has not published a transcript this app can read."
        }
        return "Nothing said yet."
    }

    /// Give up the controller of a session the server no longer has.
    ///
    /// `TmuxServer` reconciles the *connections* against `list-sessions` and is
    /// the only thing that stops one; the controllers are this object's, and
    /// nothing was reconciling them. What a left-behind one holds is not
    /// abstract: its GPU surfaces, and its panes still registered to a router
    /// whose connection has been stopped — so it keeps memory alive for a
    /// session that can never produce another byte. And because `show` looks
    /// the controller up by *name*, a new session created with the name of an
    /// old one would have been handed the stale controller, pointing at the
    /// dead connection, for as long as the app ran.
    ///
    /// A session can vanish without this app doing anything — killed from any
    /// terminal — so this runs from `refreshSidebar`, on the same reconcile the
    /// connection set is dropped by, rather than from anything the UI does.
    ///
    /// Keyed by id, this now fires only when a session is genuinely gone. Keyed
    /// by name it also fired on every rename, which is what turned renaming a
    /// session into a teardown of a session that was working perfectly.
    private func discardControllersForVanishedSessions() {
        let live = Set(allSessionIDs)
        for (id, controller) in models where !live.contains(id) {
            // The name comes off the controller's own connection, not from
            // `describe`: `TmuxServer` has already dropped the connection this
            // id would be looked up through by the time this runs, so the
            // lookup would fail on every line it is wanted for.
            let name = controller.connection.sessionName
            TmuxLog.lifecycle(
                "dropping the view controller for \(id) (\(name)) — the session is gone"
                    + " from the server",
                session: name
            )
            models.removeValue(forKey: id)
            // Its `tmux attach` child goes with it. A session that is gone
            // cannot be attached to, so the client is already dying; this is
            // what stops the view and the surface outliving it.
            embedded.removeValue(forKey: id)?.detach()
            // Leaves the fallback below to pick a session that still exists.
            if currentSessionID == id { currentSessionID = nil }
        }
    }

    /// Show a session **because the person asked for it.**
    ///
    /// Every path a person can reach — the rail, ⌃⌘1-9, next/previous session,
    /// a window clicked in another session — comes through here, and all of
    /// them cancel any startup target still waiting to be placed. Routing them
    /// past this was the defect: cancellation lived in three rail callbacks, so
    /// picking a session with the keyboard left the preference armed and it
    /// could yank the person away from their own choice a moment later. Found
    /// by review 2026-08-02, twice — the second time because the first fix only
    /// covered the mouse.
    ///
    /// Automatic navigation uses `showWithoutCancelling` instead: the fallback
    /// to the first session when the current one dies is not a choice anybody
    /// made, and must not disarm a preference that has not had its chance yet.
    func show(sessionID id: String) {
        cancelStartupTargeting()
        showWithoutCancelling(sessionID: id)
    }

    private func showWithoutCancelling(sessionID id: String) {
        guard currentSessionID != id, let connection = connection(id: id),
              let model = model(forSessionID: id),
              let embedded = embeddedController(forSessionID: id) else { return }

        currentSessionID = id
        content.show(embedded)

        // Render what tmux has already said rather than waiting to be told
        // again. A session learns its windows from notifications, and the ones
        // describing an existing session arrived when the connection attached —
        // long before this controller was on screen to hear them.
        model.syncWithModel()
        embedded.syncWithModel()
        // Only here, and never out of a text field. See `takeKeyboard`: doing
        // this on every model change is what took the rail's rename field away
        // mid-word.
        embedded.takeKeyboard()

        connection.announceStatus()
        refreshSidebar()
    }

    func showStatus(_ status: String, detail: String) {
        sidebar.showStatus(status, detail: detail)
    }

    /// ⌃⌘1-9 — the session level's counterpart to ⌘0-9 for windows.
    ///
    /// A *position* here, unlike the window shortcuts, and deliberately: tmux
    /// gives a session an id but no index, so there is no number of its own to
    /// address one by, and the rail draws sessions in tmux's order without
    /// numbering them.
    func selectSession(atSlot slot: Int) {
        let ids = allSessionIDs
        guard slot >= 0, slot < ids.count else { return }
        show(sessionID: ids[slot])
    }

    func selectAdjacentSession(offset: Int) {
        let ids = allSessionIDs
        guard !ids.isEmpty, let current = currentSessionID,
              let index = ids.firstIndex(of: current) else { return }
        show(sessionID: ids[(index + offset + ids.count) % ids.count])
    }

    /// Shut the app's tmux side down, once.
    ///
    /// Two things need releasing and they have different owners. The surfaces
    /// belong to the session controllers, which built them; the connections
    /// belong to `TmuxServer`, which created every one of them and is the only
    /// thing that stops one. Session controllers used to stop their connection
    /// as well, so every session that had ever been displayed got
    /// `detach-client` and SIGTERM twice about a millisecond apart — visible in
    /// the log as two DESTRUCTIVE lines per session. Nothing was ever observed
    /// to break, but a teardown that runs twice is a teardown whose order
    /// nobody can reason about.
    func stop() {
        aiQuotaService.stop()
        desktopCalls.stop()
        for controller in embedded.values { controller.detach() }
        for host in hosts { host.stop() }
    }
}

#if DEBUG

    extension MainViewController {
        var debugShownSessionName: String? {
            currentSessionID.flatMap { connection(id: $0)?.sessionName }
        }

        /// The sessions this controller is holding a `SessionViewController`
        /// for, as `$3 (agents)`.
        ///
        /// The one thing `debugSessionReports()` cannot show: it walks tmux's
        /// current session list, so a controller whose session is gone is
        /// absent from that report rather than flagged in it. Printed with the
        /// id because that is the leak's identity — a controller left behind
        /// has no name to look up any more.
        var debugSessionControllerNames: [String] {
            models.keys.sorted().map { describe($0) }
        }

        /// A session's model by name, on screen or not.
        ///
        /// By name because the inspector's routes are typed by a person; the
        /// name is resolved to an id here and nowhere else.
        /// A typed name resolved across every host, local first — `mini-probe`
        /// on another machine is as much a thing a test aims at as a local
        /// session, and headless runs have no pointer to reach the rail with.
        private func debugComposite(named name: String) -> String? {
            for host in hosts {
                if let id = host.server.sessionID(named: name) {
                    return SessionKey(host: host.id, session: id).composite
                }
            }
            return nil
        }

        func debugSessionController(named name: String) -> SessionModel? {
            // Made on demand rather than looked up. A session that has never
            // been shown is exactly what a test wants to aim at: driving one
            // without first putting it on screen is the only way to run a
            // check that does not take over the display of whoever is at the
            // machine. Same reasoning as `inSession` — acting on a session is
            // not conditional on having looked at it.
            debugComposite(named: name).flatMap { model(forSessionID: $0) }
        }

        /// Show a session the inspector named. Same reasoning as above.
        func debugShow(sessionNamed name: String) {
            guard let id = debugComposite(named: name) else { return }
            show(sessionID: id)
        }

        /// Put the named rail tool up, exactly as clicking its tab icon would.
        ///
        /// The tab icons are the one part of this feature a test cannot reach
        /// without a pointer, and the pointer needs an Accessibility grant an
        /// agent's shell does not have — the same gap `/paste` exists to
        /// close. Everything downstream (the child starting, the follow rule,
        /// teardown) is the real code path either way.
        func debugSelectRailTool(named name: String) {
            switch name {
            case "git": rail.select(.git)
            case "conversation": rail.select(.conversation)
            default: break
            }
            // The tab icons cannot be clicked on a collapsed rail, so this
            // route can reach a state the pointer cannot: tool switched
            // behind a hidden rail, rule saying visible, item still shut.
            // Treat it as the ⌘\-then-click a person would have typed.
            if !isConversationRailVisible, conversationVisible {
                hasPlacedConversation = false
                applyConversationVisibility()
            }
        }

        /// Every session on the server, whether or not it has ever been shown.
        /// A session with no controller still has a live connection, and its
        /// window list is exactly the thing worth diffing against tmux.
        func debugSessionReports() -> [DebugInspector.SessionReport] {
            server.sessionIDs.compactMap { id in
                guard let connection = server.connection(id: id) else { return nil }
                return DebugInspector.SessionReport(
                    connection: connection,
                    hiddenWindowIDs: models[localComposite(id)]?.hiddenWindowIDs ?? [],
                    isShown: localComposite(id) == currentSessionID
                )
            }
        }
    }

#endif
