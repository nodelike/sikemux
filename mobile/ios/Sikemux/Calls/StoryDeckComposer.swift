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
        let hasText = !composerDraft.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let hasFiles = !composerDraft.attachments.isEmpty
        let hasWordsOrPick = Self.canSubmit(mode: mode, hasText: hasText)
        let canSend = canAnswer && !draft.sending && hasWordsOrPick
        let compactChip: AnyView? =
            mode == .withPick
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

    @ViewBuilder
    private var bindingStrip: some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        switch mode {
        case .withPick:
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
        case .plainNoteOnly:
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
        case .withPick:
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
            if StoryDeckRules.answersWithUndo(call) {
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
        }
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
