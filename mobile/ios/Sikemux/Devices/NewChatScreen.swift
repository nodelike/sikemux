import SikemuxCore
import SwiftUI

/// Persists the last host used for New Chat so 1-tap launch from Home opens directly on it.
enum LastNewChatHost {
    private static let key = "lastNewChatHostCore"

    static var current: String? {
        guard let stored = UserDefaults.standard.string(forKey: key), !stored.isEmpty else { return nil }
        return stored
    }

    static func remember(_ core: String) {
        guard !core.isEmpty else { return }
        UserDefaults.standard.set(core, forKey: key)
    }

    @MainActor static func resolve(selectedCore: String?, devices: [PairedDevice]) -> String? {
        let full = devices.filter { $0.access == .full }
        guard !full.isEmpty else { return nil }
        if let selectedCore, full.contains(where: { $0.core == selectedCore }) {
            return selectedCore
        }
        let isOnline: (PairedDevice) -> Bool = { device in
            let live = Hub.shared.live(device.core)
            let status = HostStatus(live, device: device)
            return status.online || (status.stale && live.quietReconnect)
        }
        if let last = current, let match = full.first(where: { $0.core == last && isOnline($0) }) {
            return match.core
        }
        if let online = full.first(where: isOnline) {
            return online.core
        }
        return full[0].core
    }
}

/// A new chat: the agent and project it starts with, and its first message.
struct NewChatScreen: View {
    let core: String
    var project: String?
    var launcher: String?

    @State private var activeCore: String

    init(core: String, project: String? = nil, launcher: String? = nil) {
        self.core = core
        self.project = project
        self.launcher = launcher
        _activeCore = State(initialValue: core)
    }

    var body: some View {
        HostScoped(core: activeCore) {
            NewChatContent(core: $activeCore, projectId: project, launcherId: launcher)
                .environment(\.hostBackdrop, nil)
        }
        .watching(activeCore)
    }
}

private struct NewChatContent: View {
    enum SheetShown { case model, project, host, settings }

    /// How long typing rests before the draft is written down.
    private static let keepAfter: Duration = .milliseconds(400)

    /// What was sent, drawn as the chat will draw it while the agent starts.
    struct Sending {
        let message: ChatMessage
        let held: NewChatDraft.Kept
        let since: Date
    }

    @Environment(\.palette) private var palette
    @Binding var core: String
    @State var projectId: String?
    @State var launcherId: String?
    @State private var chosenMode: PermissionMode?
    /// The model, effort and speed picked for the chat before it starts, by their config ids.
    @State private var chosenConfig: [String: String] = [:]
    /// The connected providers the launcher's agent can run on, and the model picked from one.
    @State private var routes: [ModelRoute] = []
    @State private var routed: RoutePick?
    @State private var draft = NewChatDraft()
    @State private var sheet: SheetShown?
    @State private var sending: Sending?
    @State private var context: TranscriptContext?
    /// The agent an earlier try started, sent to again rather than starting another.
    @State private var started: String?
    /// Where the first message is while the host makes its worktree and starts the agent there.
    @State private var step: String?
    /// The host made this chat's worktree, so sending again starts the agent there rather than making another.
    @State private var inWorktree = false
    /// What the person flipped the worktree switch to for a project, until the host's own view says so.
    @State private var flipped: (project: String, on: Bool)?
    /// The account smart accounts will start the chat on, as the host answers for this launcher and project.
    @State private var smartPick: AccountMove?
    @StateObject private var focus = ComposerFocus()
    @State private var keyboardOpen = false

    var body: some View {
        let live = Hub.shared.live(core)
        let workspace = live.view?.workspace
        let launcher = workspace.flatMap { space in
            space.launchers.first { $0.id == launcherId } ?? space.launchers.first
        }
        let accounts = workspace?.launchers.filter { $0.provider == launcher?.provider } ?? []
        let project = workspace.flatMap { space in
            space.projects.first { $0.id == projectId } ?? space.shownProjects.first
        }
        let worktree = (flipped?.project == project?.id ? flipped?.on : nil) ?? project?.worktreeDefault ?? false
        let starting = sending != nil
        let sendable = draft.written && launcher != nil && project != nil && live.isOpen && !starting
        let blocked: String? =
            !live.isOpen
            ? (live.view != nil
                ? String(localized: "Reconnecting to the host…") : String(localized: "Not connected to the host yet."))
            : workspace != nil && project == nil ? String(localized: "No open projects on the host.") : nil
        let noAgents = workspace.map { $0.launchers.isEmpty } ?? false

        Screen {
            Nav(
                title: {
                    if let launcher {
                        ChatTitle(
                            agentId: nil, provider: launcher.provider, name: nil, title: String(localized: "New chat"),
                            crumbs: Crew.crumbs(of: nil, project: project?.id, in: live.view))
                    }
                },
                end: {
                    if accounts.count > 1 && started == nil {
                        IconButton(icon: Icons.moreVertical, label: "Chat settings") { sheet = .settings }
                    }
                })
            if let sending, launcher != nil, let context {
                VStack(alignment: .leading, spacing: 12) {
                    Spacer()
                    TranscriptMessage(message: sending.message, look: RowLook(unsent: Unsent(state: .sending)))
                    LiveTurnLine(
                        live: LiveLine(doing: Doing(step ?? String(localized: "Starting")), since: sending.since))
                }
                .environment(context)
                .padding(.horizontal, 18)
                .padding(.bottom, 28)
                .contentShape(Rectangle())
                .onTapGesture(perform: Keyboard.dismiss)
            } else {
                VStack(spacing: 10) {
                    Welcome(
                        project: project,
                        hostName: hostName,
                        hostIcon: currentHostKind.icon,
                        hostState: currentHostState(live),
                        locked: started != nil,
                        noAgents: noAgents,
                        compact: keyboardOpen,
                        onPickHost: canSwitchHost ? { sheet = .host } : nil,
                        onPickProject: { sheet = .project })
                    if let problem = draft.problem {
                        Text(problem).font(Theme.ui(13.5)).foregroundStyle(palette.danger).multilineTextAlignment(
                            .center)
                    } else if let blocked {
                        Text(blocked).metaStyle(palette).multilineTextAlignment(.center)
                    } else if let smartPick, let launcher {
                        SmartPick(move: smartPick, provider: launcher.provider)
                    } else if let launcher, let need = AgentNeed(launcher) {
                        let others = workspace?.launchers.contains {
                            $0.provider != launcher.provider && AgentNeed($0) == nil
                        }
                        AgentNeedNote(
                            need: need, title: need.title(launcher.label, on: hostName),
                            hint: others == true ? String(localized: "Or pick another agent below.") : nil)
                    }
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 12)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .center)
                .contentShape(Rectangle())
                .onTapGesture(perform: Keyboard.dismiss)
                .gesture(
                    DragGesture(minimumDistance: 12).onEnded { drag in
                        if drag.translation.height > 24 { Keyboard.dismiss() }
                    })
            }
            composer(launcher: launcher, project: project, worktree: worktree, sendable: sendable, starting: starting)
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { _ in
            keyboardOpen = true
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in
            keyboardOpen = false
        }
        .sheet(shown: Binding(get: { sheet == .model }, set: { if !$0 { sheet = nil } }), scrolls: false) {
            if let launcher {
                ConfigSheet(
                    provider: launcher.provider, agents: Composer.agents(core: core),
                    onAgent: { agent in
                        launcherId = workspace?.launchers.first { $0.provider == agent }?.id
                        chosenMode = nil
                        chosenConfig = [:]
                        routed = nil
                    },
                    model: picked(launcher.model), effort: picked(launcher.effort), speed: nil,
                    onPick: { picker, value in
                        chosenConfig[picker.id] = value
                        if picker.id == launcher.model?.id {
                            routed = nil
                            sheet = nil
                        }
                    },
                    routes: routes, routed: routed,
                    onRoute: {
                        routed = $0
                        sheet = nil
                    },
                    recent: launcher.recentModels ?? []
                )
            }
        }
        .sheet(shown: Binding(get: { sheet == .settings }, set: { if !$0 { sheet = nil } })) {
            if let launcher {
                AccountPicker(accounts: accounts, chosen: launcher) {
                    launcherId = $0.id
                    sheet = nil
                }
            }
        }
        .onAppear { draft.restore(core: core) }
        .task(id: [core, launcher?.id, project?.id, live.isOpen ? "open" : nil]) {
            smartPick = nil
            guard let launcher, let project, let connection = live.connection else { return }
            do {
                smartPick = try await connection.call(
                    PhoneCall.SmartPick.self, SmartPickParams(launcher: launcher.id, project: project.id))
            } catch {
                print("sikemux: could not read the smart pick: \(Sikemux.problem(error))")
            }
        }
        .task(id: [core, launcher?.provider, project?.id, live.isOpen ? "open" : nil]) {
            routes = []
            guard let launcher, let project, let connection = live.connection else { return }
            do {
                routes = try await connection.call(
                    PhoneCall.ModelRoutes.self, RoutesParams(agent: launcher.provider, project: project.id))
            } catch {
                print("sikemux: could not read the model providers: \(Sikemux.problem(error))")
            }
        }
        .task(id: draft.print) {
            do {
                try await Task.sleep(for: Self.keepAfter)
                if sending == nil { draft.keep(core: core) }
            } catch {
                return
            }
        }
        .onDisappear { if sending == nil { draft.keep(core: core) } }
        .sheet(
            shown: Binding(get: { sheet == .project }, set: { if !$0 { sheet = nil } }),
            tall: (workspace?.shownProjects.count ?? 0) > 6,
            scrolls: false
        ) {
            ProjectSheet(
                projects: workspace?.shownProjects ?? [],
                chosen: project?.id,
                tail: { item in
                    if let branch = item.git?.branch, !branch.isEmpty {
                        Text(branch)
                            .font(Theme.mono(11))
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                    }
                },
                onChoose: {
                    if let next = $0 { projectId = next }
                    sheet = nil
                })
        }
        .sheet(shown: Binding(get: { sheet == .host }, set: { if !$0 { sheet = nil } })) {
            NewChatHostPicker(
                devices: fullAccessDevices, accountHosts: AccountHosts.shared.hosts, selectedCore: core
            ) { nextCore in
                switchHost(to: nextCore)
                sheet = nil
            }
        }
        .watchingHosts(sheet == .host ? fullAccessDevices.map(\.core) : [])
    }

    @ViewBuilder
    private func composer(
        launcher: LauncherInfo?, project: ProjectInfo?, worktree: Bool, sendable: Bool, starting: Bool
    ) -> some View {
        VStack(spacing: 0) {
            NewChatBox(
                core: core, draft: draft, focus: focus, project: project, launcher: launcher,
                mode: chosenMode ?? launcher?.permissionMode,
                model: routed?.model ?? Composer.label(picked(launcher?.model)),
                effort: Composer.label(picked(launcher?.effort)), settled: started != nil, starting: starting,
                sendable: sendable, onMode: { chosenMode = $0 }, onModel: { sheet = .model },
                onStart: { start(launcher: launcher, project: project, worktree: worktree) })
            if let project, let git = project.git {
                worktreeFooter(project: project, branch: git.branch, worktree: worktree, starting: starting)
            }
        }
        .padding(.horizontal, 10)
        .padding(.top, 8)
        .padding(.bottom, 6)
    }

    private func worktreeFooter(project: ProjectInfo, branch: String, worktree: Bool, starting: Bool) -> some View {
        let active = worktree || inWorktree
        let tint = active ? palette.accent : palette.tertiary
        return HStack(spacing: 12) {
            HStack(spacing: 5) {
                IconView(icon: Icons.git, size: 12).foregroundStyle(tint)
                Text(active ? String(localized: "new worktree from \(branch)") : branch)
                    .font(Theme.mono(11))
                    .foregroundStyle(tint)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 4)
            WorktreeSwitch(on: active, disabled: starting || inWorktree) {
                flipWorktree(project, worktree)
            }
        }
        .padding(.top, 6)
        .padding(.horizontal, 6)
    }

    private func currentHostState(_ live: HostLive) -> NewChatHostState {
        let device = Hub.shared.device(core)
        let status = HostStatus(live, device: device)
        if status.online || (status.stale && live.quietReconnect) { return .online }
        if status.connecting && status.problem == nil { return .connecting }
        return .offline
    }

    private var fullAccessDevices: [PairedDevice] {
        Hub.shared.devices.filter { $0.access == .full }
    }

    private var canSwitchHost: Bool {
        fullAccessDevices.count > 1
    }

    private var hostName: String {
        if let onAccount = AccountHosts.shared.hosts.first(where: { $0.key == core }), !onAccount.name.isEmpty {
            return onAccount.name
        }
        return Hub.shared.device(core)?.displayName ?? String(localized: "the host")
    }

    private var currentHostKind: HostKind {
        let live = Hub.shared.live(core)
        let device = Hub.shared.device(core)
        return resolveHostKind(viewKind: live.view?.hostKind, infoKind: live.host?.kind, savedKind: device?.hostKind)
    }

    private func switchHost(to nextCore: String) {
        guard nextCore != core else { return }
        VoiceStore.shared.finishDictation(in: .newChat(core: core, project: nil))
        if draft.written { draft.forget(core: core) }
        LastNewChatHost.remember(nextCore)
        projectId = nil
        launcherId = nil
        chosenMode = nil
        chosenConfig = [:]
        routes = []
        routed = nil
        flipped = nil
        smartPick = nil
        draft.problem = nil
        core = nextCore
    }

    private func flipWorktree(_ project: ProjectInfo, _ now: Bool) {
        guard let connection = Hub.shared.live(core).connection else { return }
        let on = !now
        flipped = (project.id, on)
        Task {
            do {
                _ = try await connection.call(
                    PhoneCall.SetWorktreeDefault.self, WorktreeDefaultParams(project: project.path, on: on))
            } catch {
                flipped = nil
                draft.problem = String(localized: "Could not change the worktree default: \(Sikemux.problem(error))")
            }
        }
    }

    /// `picker` with what the person picked before the chat starts as its current choice.
    private func picked(_ picker: ConfigPicker?) -> ConfigPicker? {
        guard var picker else { return nil }
        if let value = chosenConfig[picker.id] { picker.current = value }
        return picker
    }

    /// Starts the agent, makes its worktree when asked, and leaves the message with the chat to go once it is attached.
    private func start(launcher: LauncherInfo?, project: ProjectInfo?, worktree: Bool) {
        guard sending == nil, draft.written, let launcher, let project,
            let connection = Hub.shared.live(core).connection
        else { return }
        Haptics.tap()
        let since = Date()
        let held = draft.take()
        let shown = held.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let text = StashWords.withContext(shown, held.chips.map(StashWords.contextChip))
        let message = ChatMessage(
            id: "starting", role: .user, parts: shown.isEmpty ? [] : [.text(.init(id: "starting-text", text: shown))],
            attachments: held.attachments.isEmpty ? nil : held.attachments.map(\.uri.absoluteString),
            sentAt: Int(since.timeIntervalSince1970 * 1000))
        context = TranscriptContext(
            provider: launcher.provider, core: core, agentId: nil, folds: Folds(), messages: { [message] },
            toolDetail: nil)
        sending = Sending(message: message, held: held, since: since)
        draft.problem = nil
        Task {
            do {
                var agentId = started
                if agentId == nil {
                    let made = try await connection.startChat(
                        launcher: launcher.id, project: project.id, permissionMode: chosenMode?.rawValue)
                    agentId = made
                    started = made
                    if let routed {
                        let profile = launcher.id.split(separator: ":", maxSplits: 1).dropFirst().first.map(String.init)
                        _ = try await connection.call(
                            PhoneCall.HandOff.self,
                            HandOffParams(
                                agentId: made, provider: launcher.provider, profileId: profile, model: routed.model,
                                modelProvider: routed.provider))
                    } else {
                        // The model goes first, since the efforts on offer depend on it.
                        for configId in [launcher.model?.id, launcher.effort?.id].compactMap({ $0 }) {
                            if let value = chosenConfig[configId] {
                                _ = try await connection.setChatConfig(agentId: made, configId: configId, value: value)
                            }
                        }
                    }
                }
                guard let agentId else { return }
                if worktree && !inWorktree {
                    step = String(localized: "Creating worktree")
                    let made = try await connection.call(
                        PhoneCall.CreateAgentWorktree.self, AgentWorktreeParams(agentId: agentId, message: text))
                    inWorktree = true
                    if let setupError = made.setupError {
                        fail(
                            String(
                                localized:
                                    "\(setupError). The worktree is kept at \(made.worktree.path); send again to start there."
                            ))
                        return
                    }
                    step = String(localized: "Starting the agent in the worktree")
                }
                var files = held.attachments
                let (sent, failure) = await Uploads.each(
                    files,
                    put: { file in
                        let bytes = try await Task.detached { try Data(contentsOf: file.uri) }.value
                        return try await connection.attachFile(
                            agentId: agentId, name: file.name, mime: file.mime, bytes: bytes)
                    },
                    mark: { id, change in
                        if let at = files.firstIndex(where: { $0.id == id }) { change(&files[at]) }
                    })
                guard let sent else {
                    fail(failure ?? String(localized: "Could not send every file to the host"), files: files)
                    return
                }
                ChatSession.of(core: core, agentId: agentId).sendWhenAttached(text, sent)
                LastNewChatHost.remember(core)
                let taken = sent.compactMap(\.stashId) + held.chips.map(\.id)
                if !taken.isEmpty { Task { await StashStore.shared.take(taken) } }
                draft.forget(core: core)
                Router.shared.replace(.chat(core: core, agent: agentId))
            } catch {
                fail(Sikemux.problem(error))
            }
        }
    }

    private func fail(_ said: String, files: [Attachment]? = nil) {
        Haptics.failure()
        draft.problem = said
        if var held = sending?.held {
            held.attachments = files ?? held.attachments
            draft.putBack(held)
        }
        sending = nil
        step = nil
    }
}

private struct NewChatHostPicker: View {
    @Environment(\.palette) private var palette
    let devices: [PairedDevice]
    let accountHosts: [WireDevice]
    let selectedCore: String
    let onPick: (String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            SheetLabel("Host")
            VStack(spacing: 0) {
                ForEach(Array(devices.enumerated()), id: \.element.core) { index, device in
                    let onAccount = accountHosts.first { $0.key == device.core }
                    let label = onAccount.map(\.name).flatMap { $0.isEmpty ? nil : $0 } ?? device.displayName
                    let live = Hub.shared.live(device.core)
                    let status = HostStatus(live, device: device)
                    let showOnline = status.online || (status.stale && live.quietReconnect)
                    let connecting = !showOnline && status.connecting && status.problem == nil
                    let active = showOnline || connecting
                    let selected = device.core == selectedCore
                    let hostKind = resolveHostKind(
                        viewKind: live.view?.hostKind, infoKind: live.host?.kind, savedKind: device.hostKind)
                    let sub =
                        showOnline
                        ? (status.facts.isEmpty ? String(localized: "Online") : status.facts) : status.line

                    Button {
                        Haptics.select()
                        onPick(device.core)
                    } label: {
                        HStack(spacing: 12) {
                            IconView(icon: hostKind.icon, size: 21)
                                .foregroundStyle(active ? palette.host : palette.tertiary)
                                .frame(width: 28, height: 28)
                                .overlay(alignment: .bottomTrailing) {
                                    Circle()
                                        .fill(showOnline ? palette.live : connecting ? palette.warn : palette.danger)
                                        .overlay(Circle().strokeBorder(palette.raised, lineWidth: 2))
                                        .frame(width: 9, height: 9)
                                        .offset(x: 2, y: 0)
                                }
                            VStack(alignment: .leading, spacing: 2) {
                                Text(label)
                                    .font(Theme.ui(15.5, .medium))
                                    .foregroundStyle(active || selected ? palette.ink : palette.tertiary)
                                    .lineLimit(1)
                                Text(sub)
                                    .font(Theme.ui(12))
                                    .foregroundStyle(palette.tertiary)
                                    .lineLimit(1)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            if selected {
                                IconView(icon: Icons.check, size: 17).foregroundStyle(palette.accent)
                            }
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)
                        .frame(minHeight: 56)
                        .background(selected ? palette.active : .clear)
                        .opacity(active || selected ? 1 : 0.65)
                        .overlay(alignment: .top) {
                            if index > 0 { Rectangle().fill(palette.border).frame(height: 1) }
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(PressFade())
                    .accessibilityAddTraits(selected ? [.isSelected, .isButton] : .isButton)
                }
            }
            .background(RoundedRectangle(cornerRadius: Radius.card, style: .continuous).fill(palette.raised))
            .clipShape(RoundedRectangle(cornerRadius: Radius.card, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: Radius.card, style: .continuous).strokeBorder(
                    palette.border, lineWidth: 1))
        }
    }
}
