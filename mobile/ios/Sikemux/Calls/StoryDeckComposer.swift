import SwiftUI

struct StoryDeckComposerBar: View {
    @Environment(\.palette) private var palette
    let core: String
    let call: PersonCall
    @Bindable var draft: CallDraft
    let canAnswer: Bool
    var problem: String?
    let report: (String?) -> Void
    var onExpandedChange: (Bool) -> Void = { _ in }

    @State private var composerDraft = ComposerDraft.ephemeral()
    @StateObject private var focus = ComposerFocus()

    private var mode: DeckComposerMode {
        StoryDeckRules.composerMode(call, explicitChoice: draft.explicitChosen)
    }

    var body: some View {
        let hint = StoryDeckRules.composerHint(call, mode: mode)
        if mode == .secretAnswer {
            let hasText = !draft.typed.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ReplyComposer(
                text: Binding(
                    get: { draft.typed },
                    set: { next in
                        draft.typed = next
                        if problem != nil { report(nil) }
                    }
                ),
                hint: hint,
                canSend: canAnswer && !draft.sending && hasText,
                onSend: sendSecret,
                problem: problem ?? (canAnswer ? nil : CallWords.notConnected),
                secret: true,
                secretFooter: draft.typed.isEmpty ? String(localized: "Sent privately") : CallWords.hidden(draft.typed),
                busy: draft.sending,
                enabled: canAnswer,
                floating: true
            )
        } else {
            let hasText = !composerDraft.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            let hasFiles = !composerDraft.attachments.isEmpty
            let hasWordsOrPick = Self.canSubmit(mode: mode, explicitChoice: draft.explicitChosen, hasText: hasText)
            let canSend = canAnswer && !draft.sending && hasWordsOrPick
            let compactChip: AnyView? =
                (mode == .withPick || mode == .doOptionBound)
                ? AnyView(boundPickChip(compact: true))
                : nil
            DraftReplyComposer(
                draft: composerDraft,
                focus: focus,
                hint: hint,
                canSend: canSend,
                onSend: { sendNormal(hasWordsOrPick: hasWordsOrPick) },
                onProblem: { report($0) },
                problem: problem ?? (canAnswer ? nil : CallWords.notConnected),
                busy: draft.sending,
                enabled: canAnswer,
                allowSendTapWhenDim: hasFiles && !canSend && canAnswer,
                floating: true,
                core: core,
                footerNote: StoryDeckRules.composerFooterNote(mode, hasText: hasText, hasFiles: hasFiles),
                compactWhenIdle: true,
                compactChip: compactChip,
                onExpandedChange: onExpandedChange,
                topStrip: { bindingStrip }
            )
            .onChange(of: composerDraft.text) { _, next in
                if draft.typed != next { draft.typed = next }
                if problem != nil { report(nil) }
            }
            .onChange(of: call.id) { _, _ in
                composerDraft.clear()
                focus.clear()
            }
        }
    }

    @ViewBuilder
    private var bindingStrip: some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        switch mode {
        case .withPick, .doOptionBound:
            HStack {
                boundPickChip(compact: false)
                Spacer(minLength: 4)
            }
            .padding(.horizontal, 4)
            .padding(.bottom, 4)
        case .offerPick:
            if let pick = StoryDeckRules.pickOption(call) {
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
        case .heldQuestion:
            bindingInfoChip("Question, stays held", tint: palette.warn)
        case .doMessageOpen:
            bindingInfoChip("Message, ask stays open", tint: palette.secondary)
        case .plainNoteOnly, .secretAnswer:
            EmptyView()
        }
    }

    private func boundPickChip(compact: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        let label = draft.explicitChosen
            .compactMap { id in call.options.first { $0.id == id }.map(StoryDeckRules.shortLabel) }
            .joined(separator: ", ")
        let shown = label.isEmpty ? "Selected" : label
        return HStack(spacing: 4) {
            Text(compact ? shown : "With pick: \(shown)")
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

    private func bindingInfoChip(_ text: String, tint: Color) -> some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        return HStack {
            Text(text)
                .font(Theme.ui(11.5, .medium))
                .foregroundStyle(tint)
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(shape.fill(palette.raised))
                .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
            Spacer(minLength: 4)
        }
        .padding(.horizontal, 4)
        .padding(.bottom, 4)
    }

    private func sendSecret() {
        let words = draft.typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !words.isEmpty, canAnswer, !draft.sending else { return }
        report(nil)
        Keyboard.dismiss()
        HostCalls.of(core).answer(call, AnswerCallParams(id: call.id, words: words), report: { report($0) })
    }

    private func sendNormal(hasWordsOrPick: Bool) {
        let trimmed = composerDraft.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let files = composerDraft.attachments
        guard canAnswer, !draft.sending else { return }
        if !hasWordsOrPick && !files.isEmpty {
            Haptics.failure()
            report(call.options.isEmpty ? CallWords.filesNeedWords : CallWords.filesNeedChoiceOrWords)
            return
        }
        report(nil)
        Keyboard.dismiss()
        switch mode {
        case .heldQuestion, .doMessageOpen:
            StoryDeckSession.shared.sendNoteWithoutApproving(
                core: core,
                call: call,
                text: trimmed,
                attachments: files,
                onDone: {
                    composerDraft.clear()
                    focus.clear()
                    draft.typed = ""
                },
                onError: { report($0) }
            )
        case .withPick, .doOptionBound:
            let chosen = draft.explicitChosen
            let params =
                call.multi == true
                ? AnswerCallParams(id: call.id, options: chosen, note: trimmed.isEmpty ? nil : trimmed)
                : AnswerCallParams(id: call.id, option: chosen.first, note: trimmed.isEmpty ? nil : trimmed)
            let label = chosen.first.flatMap { id in call.options.first { $0.id == id }?.label } ?? "Answered"
            let summary = "Picked: \(label)"
            composerDraft.clear()
            focus.clear()
            draft.typed = ""
            if StoryDeckRules.canSwipeApprove(call) {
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
            composerDraft.clear()
            focus.clear()
            draft.typed = ""
            StoryDeckSession.shared.commitWithUndo(
                core: core,
                call: call,
                params: params,
                summary: String(localized: "Sent note"),
                attachments: files
            )
        case .secretAnswer:
            break
        }
    }

    private static func canSubmit(mode: DeckComposerMode, explicitChoice: [String], hasText: Bool) -> Bool {
        switch mode {
        case .withPick, .doOptionBound:
            return hasText || !explicitChoice.contains(CallWords.notDoingId)
        case .offerPick, .plainNoteOnly, .heldQuestion, .doMessageOpen, .secretAnswer:
            return hasText
        }
    }
}
