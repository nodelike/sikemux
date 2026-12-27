import SwiftUI

struct StoryDeckComposerBar: View {
    @Environment(\.palette) private var palette
    let core: String
    let call: PersonCall
    @Bindable var draft: CallDraft
    let canAnswer: Bool
    var problem: String?
    let report: (String?) -> Void
    var onEngagedChange: (Bool) -> Void = { _ in }

    @StateObject private var focus = ComposerFocus()
    @State private var engaged = false

    private var mode: DeckComposerMode {
        StoryDeckRules.composerMode(call, explicitChoice: draft.explicitChosen)
    }

    var body: some View {
        let hint = StoryDeckRules.composerHint(call, mode: mode)
        let hasText = !draft.typed.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let hasFiles = !draft.attachments.isEmpty
        let canSend = canAnswer && !draft.sending && Self.canSubmit(mode: mode, hasText: hasText)
        DraftReplyComposer(
            draft: draft.composer,
            focus: focus,
            target: .ask(core: core, callId: call.id, agentId: call.asker.agentId),
            hint: hint,
            canSend: canSend,
            onSend: sendNormal,
            onProblem: { report($0) },
            problem: problem ?? (canAnswer ? nil : CallWords.notConnected),
            busy: draft.sending,
            enabled: canAnswer,
            allowSendTapWhenDim: hasFiles && !canSend && canAnswer,
            footerNote: StoryDeckRules.composerFooterNote(mode, hasText: hasText, hasFiles: hasFiles),
            onEngagedChange: {
                engaged = $0
                onEngagedChange($0)
            },
            topStrip: AnyView(bindingStrip)
        )
        // Each ask gets a composer of its own, so swiping on starts at rest.
        .id(call.id)
        .onChange(of: draft.typed) { _, _ in
            if problem != nil { report(nil) }
        }
    }

    @ViewBuilder
    private var bindingStrip: some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        switch mode {
        case .withPick:
            HStack {
                boundPickChip
                Spacer(minLength: 4)
            }
            .padding(.horizontal, 4)
            .padding(.bottom, 4)
        case .offerPick:
            if engaged, let pick = StoryDeckRules.pickOption(call) {
                HStack {
                    Button {
                        Haptics.select()
                        draft.chooseExplicit(pick.id, in: call)
                    } label: {
                        HStack(spacing: 4) {
                            IconView(icon: Icons.plus, size: 11).foregroundStyle(palette.secondary)
                            Text("Add pick: \(StoryDeckRules.shortLabel(pick))")
                                .font(Theme.ui(12, .medium))
                                .foregroundStyle(palette.secondary)
                                .lineLimit(1)
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(shape.fill(palette.raised))
                        .overlay(shape.strokeBorder(palette.borderStrong, lineWidth: 1))
                    }
                    .buttonStyle(PressFade())
                    Spacer(minLength: 4)
                }
                .padding(.horizontal, 4)
                .padding(.bottom, 4)
            }
        case .plainNoteOnly:
            EmptyView()
        }
    }

    private var boundPickChip: some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        let label = draft.explicitChosen
            .compactMap { id in call.options.first { $0.id == id }.map(StoryDeckRules.shortLabel) }
            .joined(separator: ", ")
        let shown = label.isEmpty ? "Selected" : label
        return HStack(spacing: 4) {
            Text("With pick: \(shown)")
                .font(Theme.ui(12, .semibold))
                .foregroundStyle(palette.accent)
                .lineLimit(1)
                .truncationMode(.tail)
            Button {
                Haptics.select()
                draft.clearExplicit()
            } label: {
                IconView(icon: Icons.close, size: 11)
                    .foregroundStyle(palette.accent)
                    .frame(width: 16, height: 16)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Drop pick")
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(shape.fill(palette.accentSoft))
        .overlay(shape.strokeBorder(palette.accent.opacity(0.55), lineWidth: 1))
    }

    private func sendNormal() {
        let trimmed = draft.typed.trimmingCharacters(in: .whitespacesAndNewlines)
        let files = draft.attachments
        guard canAnswer, !draft.sending else { return }
        guard Self.canSubmit(mode: mode, hasText: !trimmed.isEmpty) else {
            if !files.isEmpty {
                Haptics.failure()
                report(call.options.isEmpty ? CallWords.filesNeedWords : CallWords.filesNeedChoiceOrWords)
            }
            return
        }
        report(nil)
        Keyboard.dismiss()
        switch mode {
        case .withPick:
            let chosen = draft.explicitChosen
            let params =
                call.multi == true
                ? AnswerCallParams(id: call.id, options: chosen, note: trimmed.isEmpty ? nil : trimmed)
                : AnswerCallParams(id: call.id, option: chosen.first, note: trimmed.isEmpty ? nil : trimmed)
            let label = chosen.first.flatMap { id in call.options.first { $0.id == id }?.label } ?? "Answered"
            let summary = "Picked: \(label)"
            if StoryDeckRules.answersWithUndo(call) {
                empty()
                StoryDeckSession.shared.commitWithUndo(
                    core: core,
                    call: call,
                    params: params,
                    summary: summary,
                    attachments: files
                )
            } else {
                StoryDeckSession.shared.recordImmediate(core: core, call: call, summary: summary)
                HostCalls.of(core).answer(call, params, report: { report($0) })
            }
        case .offerPick, .plainNoteOnly:
            let params = AnswerCallParams(id: call.id, words: trimmed)
            empty()
            StoryDeckSession.shared.commitWithUndo(
                core: core,
                call: call,
                params: params,
                summary: String(localized: "Sent note"),
                attachments: files
            )
        }
    }

    private func empty() {
        draft.composer.clear()
        focus.clear()
    }

    private static func canSubmit(mode: DeckComposerMode, hasText: Bool) -> Bool {
        switch mode {
        case .withPick:
            return true
        case .offerPick, .plainNoteOnly:
            return hasText
        }
    }
}
