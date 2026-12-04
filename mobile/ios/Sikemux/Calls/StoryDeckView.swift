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

    @State private var currentIndex = 0
    @State private var jumpedToInitial = false
    @State private var skippedIds: [String] = []
    @State private var dragX: CGFloat = 0
    @State private var whyOpen = false
    @State private var snoozeOpen = false
    @State private var takeoverOpen = false
    @State private var playbookCore: String?
    @State private var refused: String?
    @State private var failure: Failure?

    private var ordered: [StoryDeckItem] {
        let skipped = Set(skippedIds)
        return items.filter { !skipped.contains($0.id) } + items.filter { skipped.contains($0.id) }
    }

    private var currentItem: StoryDeckItem? {
        guard !ordered.isEmpty else { return nil }
        return ordered[min(max(0, currentIndex), ordered.count - 1)]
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
            if let item = currentItem {
                let core = item.core
                let call = item.call
                let calls = HostCalls.of(core)
                let draft = calls.draft(call)
                let watchOnly = Hub.shared.device(core)?.access == .watch
                let canAnswer = !watchOnly && Hub.shared.live(core).isOpen
                let swipeRightAllowed = StoryDeckRules.canSwipeApprove(call) && canAnswer && !draft.sending

                StoryDeckProgressBar(
                    total: ordered.count,
                    currentIndex: min(currentIndex, max(0, ordered.count - 1)),
                    hasPlaybook: availablePlaybookCore != nil,
                    onOpenPlaybook: { playbookCore = availablePlaybookCore }
                )
                .padding(.horizontal, 16)
                .padding(.top, 8)
                .padding(.bottom, 8)

                cardBody(
                    core: core,
                    call: call,
                    draft: draft,
                    canAnswer: canAnswer,
                    swipeRightAllowed: swipeRightAllowed
                )
                .padding(.horizontal, 16)
                .offset(x: dragX)
                .rotationEffect(.degrees(Double(dragX) / 42.0))
                .gesture(
                    DragGesture(minimumDistance: 20)
                        .onChanged { value in
                            guard abs(value.translation.width) > abs(value.translation.height) else { return }
                            let raw = value.translation.width
                            dragX = (raw > 0 && !swipeRightAllowed) ? min(72, raw * 0.25) : min(260, max(-260, raw))
                        }
                        .onEnded { _ in
                            handleSwipeEnd(item: item, draft: draft, swipeRightAllowed: swipeRightAllowed)
                        }
                )
                .task(id: "\(item.id)|\(Hub.shared.live(core).isOpen)") {
                    await calls.see(call)
                }

                if !watchOnly {
                    StoryDeckComposerBar(
                        core: core,
                        call: call,
                        draft: draft,
                        canAnswer: canAnswer,
                        problem: draft.sending ? nil : refused,
                        report: { refused = $0 }
                    )
                    .padding(.top, 6)
                }
            } else {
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
            }
        }
        .onChange(of: ordered.map(\.id), initial: true) { _, _ in
            guard !jumpedToInitial, let initialCallId else { return }
            if let found = ordered.firstIndex(where: { $0.call.id == initialCallId }) {
                currentIndex = found
                jumpedToInitial = true
            }
        }
        .onDisappear {
            StoryDeckSession.shared.flushPending()
        }
        .sheet(shown: $whyOpen) {
            if let item = currentItem {
                StoryWhySheet(core: item.core, call: item.call) { whyOpen = false }
            }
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
        .fullScreenCover(isPresented: $takeoverOpen) {
            if let item = currentItem, let tab = item.call.tab {
                BrowserTakeoverSheet(
                    core: item.core,
                    tab: tab,
                    askerName: item.call.asker.name,
                    onClose: { takeoverOpen = false },
                    onHandBackDone: {
                        takeoverOpen = false
                        commitPrimary(
                            core: item.core,
                            call: item.call,
                            draft: HostCalls.of(item.core).draft(item.call),
                            optionOverride: CallWords.doneId,
                            useUndo: false
                        )
                    }
                )
            }
        }
        .failureAlert($failure)
    }

    private func cardBody(
        core: String,
        call: PersonCall,
        draft: CallDraft,
        canAnswer: Bool,
        swipeRightAllowed: Bool
    ) -> some View {
        let shape = RoundedRectangle(cornerRadius: Radius.card, style: .continuous)
        let borderTint: Color =
            if dragX > 36 && swipeRightAllowed {
                palette.live
            } else if dragX > 36 {
                palette.warn
            } else if dragX < -36 {
                palette.accent
            } else {
                palette.border
            }
        let asked = CallWords.questionLines(call)
        let callCrew = crew?.writtenBy(CallWords.desk(call))
        let primaryOpt = StoryDeckRules.primaryOption(call, explicitChoice: draft.explicitChosen)
        let holdRequired = StoryDeckRules.requiresHoldToConfirm(call, optionId: primaryOpt?.id)
        let primaryLabel = StoryDeckRules.primaryActionLabel(call, explicitChoice: draft.explicitChosen)
        let hasPrimary = call.kind == .look || call.kind == .do || !call.options.isEmpty

        return ZStack(alignment: .top) {
            ScrollView(showsIndicators: false) {
                VStack(alignment: .leading, spacing: 12) {
                    StoryDeckMetaRow(
                        core: core,
                        call: call,
                        canSnooze: canAnswer && !call.snoozed,
                        onOpenChat: {
                            Haptics.tap()
                            AgentChat.open(core: core, agent: CallWords.desk(call)) { failure = $0 }
                        },
                        onSnooze: { snoozeOpen = true }
                    )
                    StoryDeckHero(
                        core: core,
                        call: call,
                        explicitChoice: draft.explicitChosen,
                        canAnswer: canAnswer,
                        onTakeOverTab: { takeoverOpen = true },
                        onSelectOption: { optionId in
                            Haptics.select()
                            draft.chooseExplicit(optionId, in: call)
                        }
                    )
                    VStack(alignment: .leading, spacing: 6) {
                        CallMarksText(
                            line: asked.first,
                            strong: palette.ink,
                            size: 20,
                            weight: .semibold,
                            tracking: -0.3,
                            color: palette.ink,
                            crew: callCrew
                        )
                        ForEach(Array(asked.rest.prefix(2).enumerated()), id: \.offset) { _, line in
                            CallMarksText(
                                line: line,
                                strong: palette.ink,
                                size: 14.5,
                                color: palette.secondary,
                                crew: callCrew
                            )
                        }
                    }
                    if StoryDeckRules.hasWhyContent(call) {
                        Button {
                            Haptics.select()
                            whyOpen = true
                        } label: {
                            Text(call.against != nil ? "Why and against" : "Why it came up")
                                .font(Theme.ui(12.5, .medium))
                                .foregroundStyle(palette.secondary)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.raised))
                                .overlay(
                                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                                        .strokeBorder(palette.border, lineWidth: 1)
                                )
                        }
                        .buttonStyle(PressFade())
                    }
                    if call.kind != .look && !call.options.isEmpty {
                        VStack(spacing: 8) {
                            ForEach(call.options, id: \.id) { option in
                                optionTile(
                                    option: option,
                                    call: call,
                                    draft: draft,
                                    canAnswer: canAnswer,
                                    callCrew: callCrew
                                )
                            }
                        }
                    }
                    if hasPrimary {
                        let notDoingNeedsWords =
                            call.kind == .do
                            && draft.explicitChosen.contains(CallWords.notDoingId)
                            && draft.typed.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        StoryPrimaryActionButton(
                            label: primaryLabel,
                            holdRequired: holdRequired,
                            enabled: canAnswer && !draft.sending && !notDoingNeedsWords,
                            onCommit: { commitPrimary(core: core, call: call, draft: draft) },
                            onReleasedEarly: { AwayNote.shown.offer(AwayNote(text: StoryDeckRules.keepHolding)) }
                        )
                    }
                }
                .padding(14)
                .tapPutsKeyboardAway()
            }
            .scrollDismissesKeyboard(.interactively)

            if abs(dragX) > 42 {
                let text = dragX > 0 ? (swipeRightAllowed ? "Approve" : "Hold to approve") : "Later"
                let tint = dragX > 0 ? (swipeRightAllowed ? palette.live : palette.warn) : palette.accent
                HStack {
                    if dragX < 0 { Spacer() }
                    Text(text)
                        .font(Theme.ui(13, .semibold))
                        .foregroundStyle(tint)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .fill(palette.ground.opacity(0.92))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .strokeBorder(tint, lineWidth: 1)
                        )
                    if dragX > 0 { Spacer() }
                }
                .padding(12)
            }
        }
        .background(shape.fill(palette.overlay))
        .overlay(shape.strokeBorder(borderTint, lineWidth: 1))
        .frame(maxHeight: .infinity)
    }

    private func optionTile(
        option: CallOption,
        call: PersonCall,
        draft: CallDraft,
        canAnswer: Bool,
        callCrew: Crew?
    ) -> some View {
        let on = draft.explicitChosen.contains(option.id)
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        return Button {
            Haptics.select()
            draft.chooseExplicit(option.id, in: call)
        } label: {
            HStack(spacing: 12) {
                CallChoiceMark(on: on)
                VStack(alignment: .leading, spacing: 2) {
                    Text(option.label)
                        .font(Theme.ui(15, .medium))
                        .foregroundStyle(palette.ink)
                    if let detail = option.detail, !detail.isEmpty {
                        CallMarksText(
                            line: detail,
                            strong: palette.secondary,
                            size: 13,
                            color: palette.tertiary,
                            crew: callCrew
                        )
                    }
                }
                Spacer(minLength: 8)
                if call.pick == option.id {
                    HStack(spacing: 4) {
                        ChiefMark(size: 12, color: palette.accent)
                        Text(CallWords.pick)
                    }
                    .font(Theme.ui(12, .medium))
                    .foregroundStyle(palette.accent)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(palette.accentSoft))
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(minHeight: 46)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!canAnswer || draft.sending)
        .background(shape.fill(on ? palette.active : palette.overlay))
        .overlay(shape.strokeBorder(on ? palette.borderStrong : palette.border, lineWidth: 1))
    }

    private func handleSwipeEnd(item: StoryDeckItem, draft: CallDraft, swipeRightAllowed: Bool) {
        if dragX > 110 && swipeRightAllowed {
            withAnimation(.easeOut(duration: 0.16)) { dragX = 420 }
            commitPrimary(core: item.core, call: item.call, draft: draft, useUndo: true)
            dragX = 0
        } else if dragX > 44 && !swipeRightAllowed {
            Haptics.failure()
            AwayNote.shown.offer(AwayNote(text: StoryDeckRules.swipeNeverApproves))
            withAnimation(.spring(duration: 0.28)) { dragX = 0 }
        } else if dragX < -110 {
            Haptics.tap()
            if ordered.count > 1 {
                skippedIds.removeAll { $0 == item.id }
                skippedIds.append(item.id)
                currentIndex = 0
                AwayNote.shown.offer(AwayNote(text: String(localized: "Moved to end of deck")))
            } else {
                snoozeOpen = true
            }
            withAnimation(.easeOut(duration: 0.16)) { dragX = 0 }
        } else {
            withAnimation(.spring(duration: 0.25)) { dragX = 0 }
        }
    }

    private func commitPrimary(
        core: String,
        call: PersonCall,
        draft: CallDraft,
        optionOverride: String? = nil,
        useUndo: Bool? = nil
    ) {
        let option =
            optionOverride.flatMap { id in call.options.first { $0.id == id } }
            ?? StoryDeckRules.primaryOption(call, explicitChoice: draft.explicitChosen)
        let note = draft.typed.trimmingCharacters(in: .whitespacesAndNewlines)
        let params: AnswerCallParams
        let summary: String
        if call.kind == .look {
            params = AnswerCallParams(id: call.id, option: CallWords.seenId)
            summary = String(localized: "Marked seen")
        } else if let option {
            params = AnswerCallParams(id: call.id, option: option.id, note: note.isEmpty ? nil : note)
            summary = "Picked: \(StoryDeckRules.shortLabel(option))"
        } else {
            return
        }
        let shouldUndo = useUndo ?? StoryDeckRules.canSwipeApprove(call)
        if shouldUndo {
            StoryDeckSession.shared.commitWithUndo(
                core: core,
                call: call,
                params: params,
                summary: summary,
                attachments: draft.attachments
            )
        } else {
            StoryDeckSession.shared.recordImmediate(core: core, call: call, summary: summary)
            HostCalls.of(core).answer(call, params, report: { refused = $0 })
        }
    }
}
