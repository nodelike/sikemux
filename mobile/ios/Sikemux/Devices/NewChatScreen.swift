import SikemuxCore
import SwiftUI

/// The account a launcher runs on, as the core names it after the agent: "Claude · Work" is Work.
@MainActor private func accountName(_ launcher: LauncherInfo, core: String) -> String {
    let prefix = "\(Catalog.label(launcher.provider, core: core)) · "
    return launcher.label.hasPrefix(prefix) ? String(launcher.label.dropFirst(prefix.count)) : launcher.label
}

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
        }
        .watching(activeCore)
    }
}

private struct NewChatContent: View {
    enum SheetShown { case model, project, host, settings, attach }

    /// What the screen held when it was left, so coming back to it finds it as it was.
    struct Kept: Codable {
        var text: String
        var attachments: [Attachment]
        var chips: [StashItem]
    }

    /// How long typing rests before the draft is written down.
    private static let keepAfter: Duration = .milliseconds(400)

    /// What was sent, drawn as the chat will draw it while the agent starts.
    struct Sending {
        let message: ChatMessage
        let draft: String
        let attachments: [Attachment]
        let since: Date
    }

    private static let idle = String(localized: "Ask about this project, / for commands, $ for skills")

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
    @State private var draft = ""
    @State private var attachments: [Attachment] = []
    @State private var chips: [StashItem] = []
    @State private var prompt = PromptStash()
    /// What the composer held when its prompt went to the stash, to put back on Undo.
    @State private var stashedFrom: Kept?
    @State private var heldStart = false
    @State private var sheet: SheetShown?
    @State private var sending: Sending?
    @State private var context: TranscriptContext?
    @State private var problem: String?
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
    @State private var focused = false

    var body: some View {
        let live = Hub.shared.live(core)
        let workspace = live.view?.workspace
        let launcher = workspace.flatMap { space in
            space.launchers.first { $0.id == launcherId } ?? space.launchers.first
        }
        let accounts = workspace?.launchers.filter { $0.provider == launcher?.provider } ?? []
        let project = workspace.flatMap { space in space.projects.first { $0.id == projectId } ?? space.projects.first }
        let worktree = (flipped?.project == project?.id ? flipped?.on : nil) ?? project?.worktreeDefault ?? false
        let starting = sending != nil
        let sendable = written && launcher != nil && project != nil && live.isOpen && !starting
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
            if let sending, let launcher, let context {
                VStack(alignment: .leading, spacing: 12) {
                    Spacer()
                    TranscriptMessage(message: sending.message, look: RowLook(unsent: Unsent(state: .sending)))
                    ActivityLine(
                        provider: launcher.provider, doing: Doing(step ?? String(localized: "Starting")),
                        since: sending.since)
                }
                .environment(context)
                .padding(.horizontal, 18)
                .padding(.bottom, 28)
                .contentShape(Rectangle())
                .onTapGesture(perform: Keyboard.dismiss)
            } else {
                VStack(spacing: 10) {
                    if noAgents {
                        PromptGlyph(icon: Icons.agentLine, small: true)
                    } else if live.isOpen, workspace != nil, project == nil {
                        PromptGlyph(icon: Icons.folder, small: true)
                    } else if let project {
                        Welcome(project: project.name).padding(.bottom, 14)
                    }
                    if noAgents { Text("No agents on the host.").metaStyle(palette).multilineTextAlignment(.center) }
                    if let problem {
                        Text(problem).font(Theme.ui(13.5)).foregroundStyle(palette.danger).multilineTextAlignment(
                            .center)
                    } else if let blocked {
                        Text(blocked).metaStyle(palette).multilineTextAlignment(.center)
                    } else if let smartPick, let launcher {
                        SmartPick(move: smartPick, provider: launcher.provider)
                    }
                }
                .padding(.horizontal, 28)
                .padding(.bottom, 28)
                // Nothing floats mid-screen: the start sits just above the composer it leads into.
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
                .contentShape(Rectangle())
                .onTapGesture(perform: Keyboard.dismiss)
                .gesture(
                    DragGesture(minimumDistance: 12).onEnded { drag in
                        if drag.translation.height > 24 { Keyboard.dismiss() }
                    })
            }
            composer(launcher: launcher, project: project, worktree: worktree, sendable: sendable, starting: starting)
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
        .onAppear(perform: restore)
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
        .task(id: keptPrint) {
            do {
                try await Task.sleep(for: Self.keepAfter)
                keep()
            } catch {
                return
            }
        }
        .onDisappear { if sending == nil { keep() } }
        .attachSheet(
            shown: Binding(get: { sheet == .attach }, set: { if !$0 { sheet = nil } }),
            room: WireLimits.maxAttachments - attachments.count,
            onAttach: attach, onStash: { fromStash($0) }, onStashPrompt: stashable ? { stashPrompt() } : nil,
            onProblem: { problem = $0 }
        )
        .sheet(
            shown: Binding(get: { sheet == .project }, set: { if !$0 { sheet = nil } }),
            tall: (workspace?.projects.count ?? 0) > 6,
            scrolls: false
        ) {
            ProjectSheet(projects: workspace?.projects ?? [], chosen: project?.id) {
                if let next = $0 { projectId = next }
                sheet = nil
            }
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
            if let toast = prompt.toast {
                StashedToast(done: toast != .stashing) {
                    prompt.undo(
                        { id in
                            if let held = stashedFrom { putBack(held) }
                            try await StashAPI.delete(id)
                        }, report: { problem = $0 })
                }
            }
            if let query = StashWords.query(in: draft) {
                StashMenu(query: query) { fromStash([$0], base: StashWords.withoutQuery(draft)) }
            }
            VStack(spacing: 0) {
                if !attachments.isEmpty || !chips.isEmpty {
                    ComposerAttachments(
                        attachments: attachments,
                        onRemove: { id in
                            guard !starting, let at = attachments.firstIndex(where: { $0.id == id }) else { return }
                            attachments.remove(at: at)
                            draft = ImageTags.removing(at + 1, from: draft)
                        }, onRetry: { start(launcher: launcher, project: project, worktree: worktree) }
                    ) {
                        ForEach(chips, id: \.id) { chip in
                            StashChip(chip: StashWords.contextChip(chip)) { chips.removeAll { $0.id == chip.id } }
                        }
                    }
                }
                ComposerInput(
                    text: $draft, tokens: ImageTags.tokens(in: draft, count: attachments.count), placeholder: Self.idle,
                    editable: !starting, focus: focus, focusOnShow: true, onFocus: { focused = $0 },
                    attachments: attachments)
                HStack(spacing: 4) {
                    Button {
                        sheet = .attach
                    } label: {
                        IconView(icon: Icons.plus, size: 17).foregroundStyle(palette.inkDim).frame(
                            width: 32, height: 34
                        ).contentShape(Circle())
                    }
                    .buttonStyle(RowPressStyle())
                    .disabled(starting)
                    .opacity(starting ? 0.4 : 1)
                    .accessibilityLabel("Add photos, files or stash")
                    .fixedSize()
                    if let launcher {
                        YoloToggle(
                            core: core, mode: chosenMode ?? launcher.permissionMode, provider: launcher.provider,
                            locked: starting || started != nil
                        ) { chosenMode = $0 }
                        .fixedSize()
                        Capped(width: 260) {
                            ModelChip(
                                provider: launcher.provider,
                                model: routed?.model ?? Composer.label(picked(launcher.model)),
                                effort: Composer.label(picked(launcher.effort))
                            ) { sheet = .model }
                            .disabled(started != nil)
                        }
                    }
                    Spacer(minLength: 4)
                    Button {
                        // A finger lifted after holding Start has already stashed the prompt.
                        if heldStart {
                            heldStart = false
                        } else {
                            start(launcher: launcher, project: project, worktree: worktree)
                        }
                    } label: {
                        Group {
                            if starting {
                                Working()
                            } else {
                                IconView(icon: Icons.arrowUp, size: 16).foregroundStyle(palette.ground)
                            }
                        }
                        .frame(width: 34, height: 34)
                        .background(Circle().fill(palette.ink))
                        .opacity(sendable ? 1 : 0.28)
                    }
                    .buttonStyle(PressFade())
                    .simultaneousGesture(
                        LongPressGesture().onEnded { _ in
                            guard stashable else { return }
                            heldStart = true
                            stashPrompt()
                        }
                    )
                    .disabled(!sendable && !stashable)
                    .accessibilityLabel("Start")
                    .fixedSize()
                }
                .padding(.top, 4)
            }
            .padding(8)
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(palette.composer))
            .overlay {
                let box = RoundedRectangle(cornerRadius: 10, style: .continuous)
                if (chosenMode ?? launcher?.permissionMode) == .bypass {
                    box.strokeBorder(palette.accent.opacity(YoloToggle.edge), lineWidth: 1)
                } else {
                    box.strokeBorder(focused ? palette.borderSelected : palette.border, lineWidth: 1)
                }
            }
            if project != nil || canSwitchHost {
                place(project, worktree: worktree, starting: starting)
            }
        }
        .padding(.horizontal, 10)
        .padding(.top, 8)
        .padding(.bottom, 6)
    }

    /// Where the chat will run, picked from the line under the box as on the Mac's new chat: the host, then the
    /// project with its chevron, and the worktree switch at the right.
    private func place(_ project: ProjectInfo?, worktree: Bool, starting: Bool) -> some View {
        HStack(spacing: 4) {
            if canSwitchHost {
                Button {
                    Haptics.select()
                    sheet = .host
                } label: {
                    HStack(spacing: 6) {
                        IconView(icon: currentHostKind.icon, size: 12).foregroundStyle(palette.host)
                        Text(hostName).font(Theme.ui(12, .medium)).foregroundStyle(palette.ink).lineLimit(1)
                        IconView(icon: Icons.chevron, size: 10).foregroundStyle(palette.inkFaint).rotationEffect(
                            .degrees(90))
                    }
                    .padding(.horizontal, 4)
                    .frame(minHeight: 32)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .disabled(started != nil)
                .accessibilityLabel("Host, \(hostName)")
                .layoutPriority(-1)
            } else {
                HStack(spacing: 6) {
                    IconView(icon: currentHostKind.icon, size: 12).foregroundStyle(palette.tertiary)
                    Text(hostName).font(Theme.ui(12)).foregroundStyle(palette.tertiary).lineLimit(1)
                }
                .padding(.horizontal, 4)
                .layoutPriority(-1)
            }
            if let project {
                Text("/").font(Theme.ui(13)).foregroundStyle(palette.borderStrong).accessibilityHidden(true)
                Button {
                    sheet = .project
                } label: {
                    HStack(spacing: 6) {
                        IconView(icon: Icons.folder, size: 12).foregroundStyle(palette.live)
                        Text(project.name).font(Theme.ui(12, .medium)).foregroundStyle(palette.ink).lineLimit(1)
                        IconView(icon: Icons.chevron, size: 10).foregroundStyle(palette.inkFaint).rotationEffect(
                            .degrees(90))
                    }
                    .padding(.horizontal, 4)
                    .frame(minHeight: 32)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .disabled(started != nil)
                .accessibilityLabel("Project, \(project.name)")
            }
            Spacer(minLength: 4)
            if let project, project.git != nil {
                WorktreeSwitch(on: worktree || inWorktree, disabled: starting || inWorktree) {
                    flipWorktree(project, worktree)
                }
            }
        }
        .padding(.top, 4)
        .padding(.horizontal, 8)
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
        if written { DraftStore.clear(keptKey) }
        LastNewChatHost.remember(nextCore)
        projectId = nil
        launcherId = nil
        chosenMode = nil
        chosenConfig = [:]
        routes = []
        routed = nil
        flipped = nil
        smartPick = nil
        problem = nil
        core = nextCore
    }

    private var written: Bool {
        !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty || !chips.isEmpty
    }

    private var stashable: Bool { written && sending == nil }

    private var keptKey: String { "\(core):new" }

    private var kept: Kept? {
        written ? Kept(text: draft, attachments: attachments, chips: chips) : nil
    }

    /// Changes whenever what would be kept does, so the draft is written down once typing rests.
    private var keptPrint: String {
        "\(draft)|\(attachments.map(\.id))|\(chips.map(\.id))"
    }

    private func restore() {
        guard draft.isEmpty, attachments.isEmpty, chips.isEmpty,
            let held = DraftStore.load(keptKey, as: Kept.self)
        else { return }
        draft = held.text
        attachments = held.attachments.filter { FileManager.default.fileExists(atPath: $0.uri.path) }
        chips = held.chips
    }

    private func keep() {
        if let kept { DraftStore.save(keptKey, kept) } else { DraftStore.clear(keptKey) }
    }

    /// Stashes what the composer holds as one prompt and empties it; Undo puts it back.
    private func stashPrompt() {
        let held = Kept(text: draft, attachments: attachments, chips: chips)
        stashedFrom = held
        draft = ""
        attachments = []
        chips = []
        prompt.stash(
            {
                let words = StashWords.withContext(
                    held.text.trimmingCharacters(in: .whitespacesAndNewlines), held.chips.map(StashWords.contextChip))
                let text = words.isEmpty ? held.attachments.map(\.name).joined(separator: ", ") : words
                do {
                    let files = held.attachments.map { StashFile(url: $0.uri, name: $0.name, mime: $0.mime) }
                    return try await StashAPI.stashPrompt(text: text, files: files).id
                } catch {
                    putBack(held)
                    throw error
                }
            }, report: { problem = $0 })
    }

    private func putBack(_ held: Kept) {
        draft = [held.text, draft].filter { !$0.isEmpty }.joined(separator: "\n\n")
        attachments = held.attachments + attachments
        chips = held.chips + chips.filter { chip in !held.chips.contains { $0.id == chip.id } }
    }

    /// Adds what was picked and names each picture in the words at the caret, as `[Image #n]`.
    private func attach(_ picked: [Attachment]) {
        let (fits, notice) = Uploads.fitting(held: attachments.count, picked)
        if let notice { problem = notice }
        let held = attachments.count
        attachments += fits
        let numbers = fits.enumerated().filter { $0.element.kind == .image }.map { held + $0.offset + 1 }
        draft = ImageTags.written(draft, at: focus.caret, numbers: numbers)
    }

    /// Stash items into the message: notes into its words, links and text as chips, files fetched to go with it.
    private func fromStash(_ items: [StashItem], base: String? = nil) {
        let put = StashWords.intoMessage(items, draft: base ?? draft)
        draft = put.draft
        chips += put.chips.filter { chip in !chips.contains { $0.id == chip.id } }
        if let files = put.files {
            Task {
                do {
                    attach(
                        try await files.value.map {
                            var file = Pick.file($0.url)
                            file.stashId = $0.item.id
                            return file
                        })
                } catch {
                    problem = String(localized: "Could not pick: \(Sikemux.problem(error))")
                }
            }
        }
        if !put.restored.isEmpty { Task { await StashStore.shared.take(put.restored) } }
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
                problem = String(localized: "Could not change the worktree default: \(Sikemux.problem(error))")
            }
        }
    }

    /// Starts the agent, makes its worktree when asked, and leaves the message with the chat to go once it is attached.
    /// `picker` with what the person picked before the chat starts as its current choice.
    private func picked(_ picker: ConfigPicker?) -> ConfigPicker? {
        guard var picker else { return nil }
        if let value = chosenConfig[picker.id] { picker.current = value }
        return picker
    }

    private func start(launcher: LauncherInfo?, project: ProjectInfo?, worktree: Bool) {
        let text = StashWords.withContext(
            draft.trimmingCharacters(in: .whitespacesAndNewlines), chips.map(StashWords.contextChip))
        guard sending == nil, !text.isEmpty || !attachments.isEmpty, let launcher, let project,
            let connection = Hub.shared.live(core).connection
        else { return }
        Haptics.tap()
        let since = Date()
        let shown = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        let message = ChatMessage(
            id: "starting", role: .user, parts: shown.isEmpty ? [] : [.text(.init(id: "starting-text", text: shown))],
            attachments: attachments.isEmpty ? nil : attachments.map(\.uri.absoluteString),
            sentAt: Int(since.timeIntervalSince1970 * 1000))
        context = TranscriptContext(
            provider: launcher.provider, core: core, agentId: nil, folds: Folds(), messages: { [message] },
            toolDetail: nil)
        sending = Sending(message: message, draft: draft, attachments: attachments, since: since)
        draft = ""
        attachments = []
        problem = nil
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
                var files = sending?.attachments ?? []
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
                let taken = sent.compactMap(\.stashId) + chips.map(\.id)
                if !taken.isEmpty { Task { await StashStore.shared.take(taken) } }
                chips = []
                DraftStore.clear(keptKey)
                Router.shared.replace(.chat(core: core, agent: agentId))
            } catch {
                fail(Sikemux.problem(error))
            }
        }
    }

    private func fail(_ said: String, files: [Attachment]? = nil) {
        Haptics.failure()
        problem = said
        draft = sending?.draft ?? draft
        attachments = files ?? sending?.attachments ?? attachments
        sending = nil
        step = nil
    }
}

private struct AccountPicker: View {
    @Environment(\.palette) private var palette
    @Environment(\.hostCore) private var core
    let accounts: [LauncherInfo]
    let chosen: LauncherInfo
    let onChoose: (LauncherInfo) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                AgentMark(provider: chosen.provider, size: 20)
                Text(Catalog.label(chosen.provider, core: core)).font(Theme.ui(17, .semibold)).tracking(-0.35)
                    .foregroundStyle(palette.ink)
            }
            .padding(.horizontal, 4)
            SheetLabel("Account")
            VStack(spacing: 0) {
                ForEach(Array(accounts.enumerated()), id: \.element.id) { index, launcher in
                    let on = launcher.id == chosen.id
                    Button {
                        onChoose(launcher)
                    } label: {
                        HStack(spacing: 12) {
                            AgentMark(provider: launcher.provider, size: 18)
                            Text(accountName(launcher, core: core))
                                .font(Theme.ui(15.5, .medium))
                                .foregroundStyle(on ? palette.ink : palette.secondary)
                                .lineLimit(1)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            if on { IconView(icon: Icons.check, size: 17).foregroundStyle(palette.ink) }
                        }
                        .padding(.horizontal, 14)
                        .frame(minHeight: 52)
                        .background(on ? palette.active : .clear)
                        .overlay(alignment: .top) { if index > 0 { Rectangle().fill(palette.border).frame(height: 1) } }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(on ? [.isSelected] : [])
                }
            }
            .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(palette.raised))
            .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(palette.border, lineWidth: 1))
        }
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
