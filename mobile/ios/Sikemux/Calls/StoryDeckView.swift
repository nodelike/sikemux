import SwiftUI

struct StoryDeckItem: Identifiable {
    let core: String
    let call: PersonCall
    var id: String { "\(core)|\(call.id)" }
}

struct StoryDeckView: View {
    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    let items: [StoryDeckItem]
    let snoozed: [(core: String, call: PersonCall)]
    var initialCallId: String? = nil
    var coreScope: String? = nil
    var onBack: (() -> Void)? = nil

    @State private var currentIndex = 0
    @State private var jumpedToInitial = false
    @State private var snoozeOpen = false
    @State private var takeoverOpen = false
    @State private var frontTab: CallFront.Tab?
    @State private var writing = false
    @State private var playbookCore: String?
    @State private var refused: String?
    @State private var failure: Failure?

    private var currentItem: StoryDeckItem? {
        guard !items.isEmpty else { return nil }
        return items[min(max(0, currentIndex), items.count - 1)]
    }

    private var availablePlaybookCore: String? {
        if let candidate = currentItem?.core ?? coreScope, Hub.shared.live(candidate).view?.attention != nil {
            return candidate
        }
        return Hub.shared.devices.first { Hub.shared.live($0.core).view?.attention != nil }?.core
    }

    var body: some View {
        let deck = StoryDeckSession.shared
        VStack(spacing: 0) {
            AwayNoteView()
                .padding(.horizontal, 16)
            if let item = currentItem {
                let core = item.core
                let call = item.call
                let calls = HostCalls.of(core)
                let draft = calls.draft(call)
                let watchOnly = Hub.shared.device(core)?.access == .watch
                let canAnswer = !watchOnly && Hub.shared.live(core).isOpen
                let primaryLabel = StoryDeckRules.primaryActionLabel(call, explicitChoice: draft.explicitChosen)
                let hasPrimary = !call.options.isEmpty
                let hasComposer = CallWords.hasAskerAgent(call)
                let spoken = DictationTarget.ask(core: core, callId: call.id, agentId: call.asker.agentId)
                let speaking = VoiceStore.shared.dictation(in: spoken) != nil

                StoryDeckProgressBar(
                    total: items.count,
                    currentIndex: min(currentIndex, max(0, items.count - 1)),
                    hasPlaybook: availablePlaybookCore != nil,
                    onBack: onBack,
                    onOpenPlaybook: { playbookCore = availablePlaybookCore }
                )
                .padding(.leading, onBack != nil ? 6 : 16)
                .padding(.trailing, availablePlaybookCore != nil ? 8 : 16)
                .padding(.top, 2)
                .padding(.bottom, 4)

                cardBody(core: core, call: call, draft: draft, canAnswer: canAnswer)
                    .opensCallLinks(core: core) { failure = $0 }
                    .simultaneousGesture(edgeSwipeBack)

                if !watchOnly {
                    // The composer shows its own; an ask without one still says why its answer failed.
                    if WorkCallRules.isWorkCall(call) || !hasComposer, !draft.sending,
                        let failed = calls.failed[call.id]
                    {
                        Text(failed)
                            .font(Theme.ui(12.5))
                            .foregroundStyle(palette.danger)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, 16)
                            .padding(.top, 6)
                    }
                    if WorkCallRules.isWorkCall(call) {
                        WorkCallDock(
                            core: core, call: call, draft: draft, canAnswer: canAnswer,
                            onCommitOption: { WorkCallRules.commit(core: core, call: call, draft: draft, option: $0) }
                        )
                    } else {
                        VStack(spacing: 0) {
                            if hasPrimary && !(writing && hasComposer) {
                                StoryPrimaryActionButton(
                                    label: primaryLabel,
                                    enabled: canAnswer && !draft.sending && !speaking,
                                    onCommit: { commitPrimary(core: core, call: call, draft: draft) }
                                )
                                .padding(.horizontal, 10)
                            }
                            if hasComposer {
                                StoryDeckComposerBar(
                                    core: core, call: call, draft: draft, canAnswer: canAnswer,
                                    problem: draft.sending ? nil : refused ?? calls.failed[call.id],
                                    report: { refused = $0 },
                                    onEngagedChange: { writing = $0 }
                                )
                            }
                        }
                        .padding(.top, 6)
                        .padding(.bottom, CallWords.hasAskerAgent(call) ? 0 : 8)
                    }
                }
            } else {
                if onBack != nil || availablePlaybookCore != nil {
                    StoryDeckEmptyTopBar(
                        hasPlaybook: availablePlaybookCore != nil,
                        onBack: onBack,
                        onOpenPlaybook: { playbookCore = availablePlaybookCore }
                    )
                    .padding(.leading, onBack != nil ? 6 : 16)
                    .padding(.trailing, availablePlaybookCore != nil ? 8 : 16)
                    .padding(.top, 2)
                    .padding(.bottom, 4)
                }
                ScrollView(showsIndicators: false) {
                    StoryAllClearView(
                        recent: deck.recent,
                        snoozed: snoozed,
                        nextDeckAtMs: deck.nextDeckAtMs(core: coreScope),
                        onUndoDecision: { record in deck.undoPending(callId: record.call.id, recordId: record.id) },
                        onOpenSnoozed: { core, call in Router.shared.push(.call(core: core, call: call.id)) },
                        onUnsnooze: { core, call in HostCalls.of(core).snooze(call, until: nil) }
                    )
                    .padding(.horizontal, 16)
                }
                .simultaneousGesture(edgeSwipeBack)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .clipped()
        .onChange(of: items.map(\.id), initial: true) { _, _ in
            guard !jumpedToInitial, let initialCallId else { return }
            if let found = items.firstIndex(where: { $0.call.id == initialCallId }) {
                currentIndex = found
                jumpedToInitial = true
            }
        }
        .onChange(of: currentItem?.id) { _, _ in
            snoozeOpen = false
            takeoverOpen = false
            frontTab = nil
        }
        .onDisappear {
            StoryDeckSession.shared.flushPending()
        }
        .sheet(shown: $snoozeOpen) {
            if let item = currentItem {
                AskSnoozeSheet(
                    core: item.core,
                    call: item.call,
                    nextDeckAtMs: StoryDeckSession.shared.nextDeckAtMs(core: item.core)
                ) { snoozeOpen = false }
            }
        }
        .sheet(
            shown: Binding(get: { playbookCore != nil }, set: { if !$0 { playbookCore = nil } }),
            tall: true
        ) {
            if let core = playbookCore {
                PlaybookSheet(core: core, projectPath: nil) { playbookCore = nil }
            }
        }
        .fullScreenCover(
            isPresented: Binding(
                get: { takeoverOpen || frontTab != nil },
                set: { shown in
                    if !shown {
                        takeoverOpen = false
                        frontTab = nil
                    }
                }
            )
        ) {
            if takeoverOpen, let item = currentItem, let tab = item.call.tab {
                BrowserTakeoverSheet(
                    core: item.core,
                    agentId: tab.agentId,
                    tabId: tab.tabId,
                    handBack: .init(askerName: item.call.asker.name) {
                        takeoverOpen = false
                        StoryDeckSession.shared.recordImmediate(
                            core: item.core, call: item.call, summary: String(localized: "Handed back")
                        )
                        HostCalls.of(item.core).answer(
                            item.call, AnswerCallParams(id: item.call.id, words: "Done"), report: { refused = $0 }
                        )
                    },
                    onClose: { takeoverOpen = false }
                )
            } else if let tab = frontTab, let item = currentItem {
                BrowserTakeoverSheet(
                    core: item.core,
                    agentId: tab.agentId,
                    tabId: tab.tabId,
                    handBack: nil,
                    onClose: { frontTab = nil }
                )
            }
        }
        .failureAlert($failure)
    }

    private var edgeSwipeBack: some Gesture {
        DragGesture(minimumDistance: 20)
            .onEnded { value in
                if let onBack,
                    value.startLocation.x < 24,
                    value.translation.width > 72,
                    abs(value.translation.width) > abs(value.translation.height)
                {
                    Haptics.tap()
                    onBack()
                }
            }
    }

    /// Like a story: a tap on the card's left third goes back an ask, on its right third goes on to the next.
    private func storyTap(at x: CGFloat, width: CGFloat) {
        let step = x < width * 0.3 ? -1 : x > width * 0.7 ? 1 : 0
        let target = currentIndex + step
        guard step != 0, items.indices.contains(target) else { return }
        Haptics.tap()
        withAnimation(.easeOut(duration: 0.18)) { currentIndex = target }
    }

    private func cardBody(
        core: String,
        call: PersonCall,
        draft: CallDraft,
        canAnswer: Bool
    ) -> some View {
        let parsed = StoryDeckRules.parseQuestion(call)
        let callCrew = crew?.writtenBy(CallWords.desk(call))

        return GeometryReader { geo in
            ScrollView(showsIndicators: false) {
                VStack(alignment: .leading, spacing: 10) {
                    if WorkCallRules.isWorkCall(call) {
                        WorkCallCardBody(
                            core: core, call: call, canSnooze: canAnswer && !call.snoozed,
                            onSnooze: { snoozeOpen = true }
                        )
                    } else {
                        StoryDeckMetaRow(
                            core: core, call: call, canSnooze: canAnswer && !call.snoozed,
                            onOpenChat: {
                                Haptics.tap()
                                AgentChat.open(core: core, agent: CallWords.desk(call)) { failure = $0 }
                            },
                            onSnooze: { snoozeOpen = true }
                        )
                        questionSection(parsed: parsed, callCrew: callCrew).padding(.top, -2)
                        if StoryDeckHero.shows(call) {
                            StoryDeckHero(
                                core: core, call: call, explicitChoice: draft.explicitChosen, canAnswer: canAnswer,
                                onTakeOverTab: { takeoverOpen = true }, onOpenFrontTab: { tab in frontTab = tab },
                                onSelectOption: { optionId in
                                    Haptics.select()
                                    draft.chooseExplicit(optionId, in: call)
                                }
                            )
                        }
                        let context = StoryDeckRules.context(call, parsed: parsed)
                        let action = call.action?.trimmingCharacters(in: .whitespacesAndNewlines)
                        if !context.isEmpty || action?.isEmpty == false {
                            StoryDeckContextBlock(
                                context: context, action: action?.isEmpty == false ? action : nil, crew: callCrew
                            )
                            .padding(.top, 2)
                        }
                        if !call.options.isEmpty {
                            StoryDeckChoices(
                                call: call, parsed: parsed, chosen: draft.explicitChosen,
                                enabled: canAnswer && !draft.sending, crew: callCrew,
                                onChoose: { draft.chooseExplicit($0, in: call) }
                            )
                            .padding(.top, 2)
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 16)
                .padding(.vertical, 4)
                .frame(minHeight: geo.size.height, alignment: .top)
                .contentShape(Rectangle())
                .onTapGesture { location in storyTap(at: location.x, width: geo.size.width) }
                .tapPutsKeyboardAway()
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func questionSection(parsed: StoryDeckQuestion, callCrew: Crew?) -> some View {
        let asked = parsed.heading ?? parsed.body ?? ""
        return CallMarksText(
            line: asked, strong: palette.ink, size: 17.5, weight: .semibold, tracking: -0.25, lineSpacing: 2,
            color: palette.ink, crew: callCrew
        )
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func commitPrimary(
        core: String, call: PersonCall, draft: CallDraft, optionOverride: String? = nil, useUndo: Bool? = nil
    ) {
        let option =
            optionOverride.flatMap { id in call.options.first { $0.id == id } }
            ?? StoryDeckRules.primaryOption(call, explicitChoice: draft.explicitChosen)
        guard let option else { return }
        let note = draft.typed.trimmingCharacters(in: .whitespacesAndNewlines)
        let params = AnswerCallParams(id: call.id, option: option.id, note: note.isEmpty ? nil : note)
        let summary = "Picked: \(StoryDeckRules.shortLabel(option))"
        if useUndo ?? StoryDeckRules.answersWithUndo(call) {
            StoryDeckSession.shared.commitWithUndo(
                core: core, call: call, params: params, summary: summary, attachments: draft.attachments
            )
        } else {
            StoryDeckSession.shared.recordImmediate(core: core, call: call, summary: summary)
            HostCalls.of(core).answer(call, params, report: { refused = $0 })
        }
    }
}
