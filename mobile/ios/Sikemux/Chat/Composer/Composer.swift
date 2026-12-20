import SwiftUI

/// The bottom of a chat: what waits on the person docked above the composer, its calls folded to a line each, the menus over it, and the composer
/// with its bar of attach, stash, YOLO, model and effort, context, and send or stop.
struct Composer: View {
    @Environment(\.palette) private var palette
    let session: ChatSession
    /// The host the chat is on.
    let core: String
    let provider: String
    let running: Bool
    /// Sending while the turn runs steers into it rather than waiting behind it.
    let steers: Bool
    let placeholder: String
    /// The host would refuse a switch between YOLO and safe now.
    let modeLocked: Bool
    let watchOnly: Bool
    /// The host is out of reach, so a message is kept until it is back.
    let offline: Bool
    let hostName: String
    let onSent: () -> Void
    /// What is still going, docked on the composer's top edge while nothing more urgent is.
    var strip: AnyView?
    /// Pulling an empty composer up opens what was sent before; absent when nothing was.
    var onRecent: (() -> Void)?
    let focus: ComposerFocus
    /// Where the chat runs, said quietly under the box.
    var place: ChatPlaceInfo?

    @State private var adding = false
    @State private var configuring = false
    @State private var focused = false
    @State private var mentions: MentionSearch?
    @State private var prompt = PromptStash()
    /// The send button was held to stash the prompt, so the lift that ends the hold sends nothing.
    @State private var heldSend = false
    @State private var snoozeTick = 0
    @State private var dictation = Dictation()
    @Environment(\.scenePhase) private var scenePhase

    /// How far up an empty composer is pulled before it opens the recent prompts.
    private static let pullUp: CGFloat = 18

    var body: some View {
        VStack(spacing: 0) {
            if watchOnly {
                if let permissionDock {
                    permissionDock
                } else {
                    callsDock
                    strip
                }
                HStack(spacing: 10) {
                    IconView(icon: Icons.eye, size: 17).foregroundStyle(palette.inkDim)
                    Text("Watching").font(Theme.ui(13.5)).foregroundStyle(palette.inkDim).frame(
                        maxWidth: .infinity, alignment: .leading)
                }
                .padding(14)
                .background(composerShape.fill(palette.composer))
                .overlay(composerShape.strokeBorder(palette.border, lineWidth: 1))
            } else {
                writing
            }
            if let place { ChatPlace(place: place) }
        }
        .padding(.horizontal, 10)
        .padding(.top, 8)
        .padding(.bottom, 6)
        .task(id: session.agentId) { mentions = MentionSearch(core: core, session: session) }
        .task(id: HostCalls.of(core).nextSnoozeExpiryMs(for: session.agentId)) {
            guard let expiry = HostCalls.of(core).nextSnoozeExpiryMs(for: session.agentId) else { return }
            let nowMs = Int(Date().timeIntervalSince1970 * 1000)
            let waitMs = max(0, expiry - nowMs) + 1
            try? await Task.sleep(for: .milliseconds(waitMs))
            if !Task.isCancelled { snoozeTick += 1 }
        }
        .onChange(of: dictation.pending) { _, words in
            guard let words else { return }
            dictation.pending = nil
            session.setDraft(Dictation.joined(session.draftText, words))
        }
        .onChange(of: scenePhase) { _, phase in
            if phase != .active { finishDictation() }
        }
        .onChange(of: session.agentId) { dictation.cancel() }
        .onDisappear { finishDictation() }
    }

    private var composerShape: RoundedRectangle { RoundedRectangle(cornerRadius: 10, style: .continuous) }

    private var permissionDock: AnyView? {
        let requests = session.permissions
        guard !requests.isEmpty else { return nil }
        return AnyView(
            PermissionDock(
                requests: requests, provider: provider, answering: session.answering, onAnswer: session.answer))
    }

    private var callsDock: AnyView? {
        let _ = snoozeTick
        let calls = HostCalls.of(core)
        let queue = calls.queue(for: session.agentId)
        guard !queue.isEmpty else { return nil }
        let card = RoundedRectangle(cornerRadius: Radius.card, style: .continuous)
        return AnyView(
            CallRows(calls: queue, counted: CallWords.waiting, opens: true) { call in
                Router.shared.push(.call(core: core, call: call.id))
            }
            .background(card.fill(palette.raised))
            .clipShape(card)
            .overlay(card.strokeBorder(palette.border, lineWidth: 1))
            .padding(.bottom, 8))
    }

    @ViewBuilder
    private var writing: some View {
        let rows = session.rows
        let draft = session.draft!
        let text = draft.text
        let matches = Self.matching(rows.commands, text)
        let stashQuery = matches.isEmpty ? StashWords.query(in: text) : nil
        let typed = Mentions.typed(text, draft.tokens)
        let permissionDock = permissionDock
        let attachments = draft.attachments
        let chips = draft.chips
        let uploading = draft.uploading
        let room = WireLimits.maxAttachments - attachments.count
        let written = !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let sendable = written || !attachments.isEmpty || !chips.isEmpty

        if let permissionDock {
            permissionDock
        } else {
            callsDock
        }
        if !matches.isEmpty { commands(matches) }
        if let stashQuery {
            StashMenu(query: stashQuery) { item in fromStash([item], base: StashWords.withoutQuery(text)) }
        }
        if let typed, let search = mentions {
            let found = search.rows(typed)
            MentionMenu(typed: typed, rows: found.rows, empty: found.empty) { trigger in
                let at = typed.start
                session.setDraft(text.units(0, at) + trigger.rawValue + text.units(at + 1, (text as NSString).length))
            }
            .onAppear { search.ask(typed) }
            .onChange(of: typed) { _, now in search.ask(now) }
        }
        if let toast = prompt.toast {
            StashedToast(done: toast != .stashing) {
                prompt.undo({ id in try await session.unstashPrompt(id) }, report: session.report)
            }
        }
        if permissionDock == nil && matches.isEmpty && stashQuery == nil && typed == nil { strip }
        let edge = session.permissionMode == .bypass ? palette.accent.opacity(YoloToggle.edge) : nil
        ComposerCard(focused: focused || dictation.active, borderColor: edge) {
            if let problem = dictation.problem {
                DictationNotice(problem: problem) { dictation.problem = nil }
            }
            if !attachments.isEmpty || !chips.isEmpty {
                ComposerAttachments(
                    attachments: attachments, core: core, onRemove: session.removeAttachment, onRetry: send
                ) {
                    ForEach(chips, id: \.uri) { chip in
                        StashChip(chip: chip) { session.draft.removeChip(chip.uri) }
                    }
                }
            }
            if dictation.active {
                DictationPanel(
                    dictation: dictation, draft: text,
                    onCancel: {
                        Haptics.select()
                        dictation.cancel()
                    },
                    onDone: {
                        Haptics.select()
                        finishDictation()
                    },
                    onSend: { finishDictation(thenSend: true) }
                )
            } else {
                ComposerInput(
                    text: Binding(get: { session.draftText }, set: { session.setDraft($0) }),
                    tokens: draft.tokens, placeholder: placeholder, editable: !uploading, focus: focus,
                    onFocus: { focused = $0 }, attachments: attachments, core: core
                )
                bar(rows: rows, sendable: sendable, uploading: uploading)
            }
        }
        .simultaneousGesture(
            DragGesture(minimumDistance: Self.pullUp).onChanged { drag in
                guard text.isEmpty, let onRecent, -drag.translation.height > Self.pullUp,
                    -drag.translation.height > abs(drag.translation.width) * 2
                else { return }
                Haptics.select()
                onRecent()
            },
            including: text.isEmpty && onRecent != nil ? .all : .subviews
        )
        .attachSheet(
            shown: $adding, room: room,
            onAttach: { session.attach($0, at: focus.caret) },
            onStash: { fromStash($0) },
            onStashPrompt: sendable && !uploading ? { stashPrompt() } : nil,
            onProblem: { session.report($0) }
        )
        .liftedSheet(shown: $configuring, scrolls: false) {
            ConfigSheet(
                provider: provider, agents: Self.agents(core: core),
                onAgent: { agent in
                    configuring = false
                    session.handOff(to: agent)
                },
                model: rows.model, effort: rows.effort, speed: rows.speed, usage: rows.usage,
                unread: rows.modelsUnread, hostName: hostName,
                expiredCache: session.expiredCache, onSummarise: session.setSummarise,
                onPick: { picker, value in
                    session.setConfig(picker.id, value)
                    if picker.id == rows.model?.id { configuring = false }
                },
                recent: Self.recentModels(core: core, provider: provider)
            )
        }
    }

    private func bar(rows: ChatRows, sendable: Bool, uploading: Bool) -> some View {
        let model =
            Self.label(rows.model)
            ?? rows.modelsUnread.map {
                $0.kind == .signIn ? String(localized: "Signed out") : String(localized: "No models")
            }
        let effort = Self.label(rows.effort)
        return HStack(spacing: 4) {
            Button {
                adding = true
            } label: {
                IconView(icon: Icons.plus, size: 17).foregroundStyle(palette.inkDim).frame(width: 32, height: 34)
                    .contentShape(Circle())
            }
            .buttonStyle(ActiveFill(radius: 17))
            .disabled(uploading)
            .opacity(uploading ? 0.4 : 1)
            .accessibilityLabel("Add photos, files or stash")
            .fixedSize()
            YoloToggle(
                core: core, mode: session.permissionMode, provider: provider,
                locked: modeLocked, onToggle: session.setPermissionMode, work: rows.sessionMode,
                onWork: { picker, value in session.setConfig(picker.id, value) }
            )
            .fixedSize()
            Capped(width: 260) {
                ModelChip(provider: provider, model: model, effort: effort) {
                    configuring = true
                    session.readModels()
                }
            }
            Spacer(minLength: 4)
            if !uploading {
                MicButton {
                    UIApplication.shared.sendAction(
                        #selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
                    dictation.start()
                }
                .fixedSize()
            }
            sendOrStop(sendable: sendable, uploading: uploading)
                .fixedSize()
        }
        .padding(.top, 4)
    }

    @ViewBuilder
    private func sendOrStop(sendable: Bool, uploading: Bool) -> some View {
        if sendable || !running {
            Button {
                if heldSend {
                    heldSend = false
                    return
                }
                send()
            } label: {
                SendCircle(busy: uploading, dim: !sendable)
            }
            .buttonStyle(PressFade())
            .disabled(uploading)
            .simultaneousGesture(
                LongPressGesture().onEnded { _ in
                    guard sendable else { return }
                    heldSend = true
                    stashPrompt()
                }
            )
            .accessibilityLabel(
                uploading
                    ? String(localized: "Sending files")
                    : offline
                        ? String(localized: "Send, waiting for \(hostName)")
                        : running
                            ? (steers
                                ? String(localized: "Send to steer this turn")
                                : String(localized: "Send after this turn"))
                            : String(localized: "Send")
            )
            .accessibilityHint(sendable ? "Hold to stash this prompt" : "")
        } else {
            Button(action: session.cancel) {
                RoundedRectangle(cornerRadius: 2, style: .continuous)
                    .fill(palette.ground)
                    .frame(width: 10, height: 10)
                    .frame(width: 34, height: 34)
                    .background(Circle().fill(palette.ink))
            }
            .buttonStyle(PressFade())
            .accessibilityLabel("Stop")
        }
    }

    private func commands(_ matches: [ChatCommandInfo]) -> some View {
        VStack(spacing: 4) {
            ForEach(matches, id: \.name) { command in
                Button {
                    session.setDraft("/\(command.name) ")
                } label: {
                    HStack(spacing: 10) {
                        Text("/\(command.name)").font(Theme.mono(13)).foregroundStyle(palette.accent)
                        Text(command.description).font(Theme.ui(13)).foregroundStyle(palette.tertiary).lineLimit(1)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .padding(.horizontal, 12)
                    .frame(minHeight: 40)
                    .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(palette.overlay))
                    .overlay(
                        RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(
                            palette.border, lineWidth: 1)
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("/\(command.name), \(command.description)")
            }
        }
        .padding(.bottom, 8)
    }

    private func send() {
        let text = session.draftText.trimmingCharacters(in: .whitespacesAndNewlines)
        let draft = session.draft!
        let sendable = !text.isEmpty || !draft.attachments.isEmpty || !draft.chips.isEmpty
        guard sendable, !draft.uploading else { return }
        if Self.side(text) == nil, let unknown = Self.unknownCommand(text, session.rows.commands) {
            session.report(String(localized: "/\(unknown) is not available in this session"))
            return
        }
        if Self.side(text) != nil && offline {
            session.report(String(localized: "Waiting for \(hostName) to reconnect"))
            return
        }
        Haptics.tap()
        if let aside = Self.side(text) {
            Task {
                if await session.startSideChat(aside) { sent() }
            }
        } else if session.send(text, steers: steers) {
            sent()
        }
    }

    /// Ends listening and adds what was heard to the draft, sending it when asked.
    private func finishDictation(thenSend: Bool = false) {
        if dictation.phase == .starting { dictation.cancel() }
        guard dictation.phase == .listening else { return }
        dictation.finish { words in
            session.setDraft(Dictation.joined(session.draftText, words))
            if thenSend { send() }
        }
    }

    private func sent() {
        session.setDraft("")
        onSent()
    }

    private func stashPrompt() {
        prompt.stash(
            {
                let id = try await session.stashPrompt()
                focus.clear()
                return id
            }, report: session.report)
    }

    private func fromStash(_ items: [StashItem], base: String? = nil) {
        if let base, base != session.draftText { session.setDraft(base) }
        Task {
            do {
                try await session.attachStash(items.map(\.id))
            } catch {
                session.report(String(localized: "could not attach it: \(problem(error))"))
            }
        }
    }

    /// The name of the value a picker holds, or the value itself when its choices do not list it.
    /// The agents the host can start, each once, in the order it lists them.
    static func agents(core: String) -> [String] {
        var seen = Set<String>()
        return (Hub.shared.live(core).view?.workspace.launchers ?? []).map(\.provider).filter {
            seen.insert($0).inserted
        }
    }

    static func recentModels(core: String, provider: String) -> [RecentModel] {
        Hub.shared.live(core).view?.workspace.launchers.first { $0.provider == provider }?.recentModels ?? []
    }

    static func label(_ picker: ConfigPicker?) -> String? {
        guard let picker else { return nil }
        if let found = picker.choices.first(where: { $0.value == picker.current }) { return found.label }
        return picker.current.isEmpty ? nil : picker.current
    }

    /// `/side`, which Sikemux answers itself by opening a side chat, ahead of the agent's own commands.
    static let sideCommand = ChatCommandInfo(
        name: "side", description: String(localized: "Ask aside, with this chat's context"))

    /// The question after `/side`, empty when none, or nil when the text is not `/side`.
    static func side(_ text: String) -> String? {
        guard text == "/side" || text.hasPrefix("/side ") || text.hasPrefix("/side\n") else { return nil }
        return text.dropFirst(5).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The slash commands with what is typed anywhere in their name, while only a command is typed: Sikemux's own
    /// first, then the agent's.
    static func matching(_ commands: [ChatCommandInfo], _ typed: String) -> [ChatCommandInfo] {
        guard typed.hasPrefix("/"), !typed.contains(where: \.isWhitespace) else { return [] }
        let needle = typed.dropFirst().lowercased()
        let all = [sideCommand] + commands.filter { $0.name != sideCommand.name }
        return Array(all.filter { needle.isEmpty || $0.name.lowercased().contains(needle) }.prefix(8))
    }

    /// The command a message opens with that the session does not offer. A session that lists none is taken at its
    /// word, and a path such as `/usr/bin` goes to the agent as text.
    static func unknownCommand(_ text: String, _ commands: [ChatCommandInfo]) -> String? {
        guard text.hasPrefix("/"), !commands.isEmpty else { return nil }
        let word = text.dropFirst().prefix { !$0.isWhitespace }
        guard !word.isEmpty, word.allSatisfy({ $0.isLetter || $0.isNumber || "_:.-".contains($0) }) else { return nil }
        let name = String(word)
        return commands.contains { $0.name == name } ? nil : name
    }
}

/// Its content at its own width, but never wider than `width`, as a capped flexible box sits in a row.
struct Capped: Layout {
    let width: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        subviews.first?.sizeThatFits(capped(proposal)) ?? .zero
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
    }

    private func capped(_ proposal: ProposedViewSize) -> ProposedViewSize {
        ProposedViewSize(width: min(proposal.width ?? width, width), height: proposal.height)
    }
}

/// The model and its effort in one chip, as on the Mac, such as "Opus 5.5 · ◔ High"; the effort's word drops
/// first when tight, then its gauge, then the model's name shortens with ellipsis. With neither said yet it names
/// the agent.
struct ModelChip: View {
    @Environment(\.palette) private var palette
    @Environment(\.hostCore) private var core
    let provider: String
    let model: String?
    let effort: String?
    let action: () -> Void

    var body: some View {
        let named = model ?? (effort == nil ? Catalog.label(provider, core: core) : nil)
        Button(action: action) {
            ViewThatFits(in: .horizontal) {
                if let effort {
                    chipRow(named: named, showModel: named != nil, showGauge: true, effort: effort, truncates: false)
                }
                if effort != nil {
                    chipRow(named: named, showModel: named != nil, showGauge: true, effort: nil, truncates: false)
                }
                if named != nil {
                    chipRow(named: named, showModel: true, showGauge: false, effort: nil, truncates: false)
                }
                chipRow(
                    named: named, showModel: named != nil, showGauge: named == nil && effort != nil, effort: nil,
                    truncates: true)
            }
            .padding(.horizontal, 6)
            .frame(height: 34)
            .contentShape(Rectangle())
        }
        .buttonStyle(ActiveFill(radius: 7))
        .accessibilityLabel(
            [named.map { String(localized: "Model, \($0)") }, effort.map { String(localized: "Effort, \($0)") }]
                .compactMap { $0 }.joined(separator: ", "))
    }

    @ViewBuilder
    private func chipRow(
        named: String?, showModel: Bool, showGauge: Bool, effort: String?, truncates: Bool
    ) -> some View {
        HStack(spacing: 4) {
            if let named {
                AgentMark(provider: provider, size: 16).fixedSize()
                if showModel {
                    if truncates {
                        Text(named).font(Theme.ui(12.5)).foregroundStyle(palette.accent).lineLimit(1)
                            .truncationMode(.tail)
                    } else {
                        Text(named).font(Theme.ui(12.5)).foregroundStyle(palette.accent).lineLimit(1).fixedSize()
                    }
                }
            }
            if showGauge {
                if named != nil {
                    Text(verbatim: "·").font(Theme.ui(12.5)).foregroundStyle(palette.inkFaint).fixedSize()
                }
                IconView(icon: Icons.gauge, size: 13).foregroundStyle(palette.inkDim).fixedSize()
                if let effort {
                    Text(effort).font(Theme.ui(12.5)).foregroundStyle(palette.inkDim).lineLimit(1).fixedSize()
                }
            }
            IconView(icon: Icons.chevron, size: 10)
                .foregroundStyle(named != nil ? palette.accent : palette.inkDim)
                .rotationEffect(.degrees(90))
                .opacity(0.6)
                .fixedSize()
        }
    }
}

/// The composer's send arrow on its round button, a spinner while what it sends is on its way.
struct SendCircle: View {
    @Environment(\.palette) private var palette
    let busy: Bool
    let dim: Bool

    var body: some View {
        Group {
            if busy {
                ProgressView().tint(palette.ground).controlSize(.small)
            } else {
                IconView(icon: Icons.arrowUp, size: 16).foregroundStyle(palette.ground)
            }
        }
        .frame(width: 34, height: 34)
        .background(Circle().fill(palette.ink))
        .opacity(dim ? 0.28 : 1)
    }
}
