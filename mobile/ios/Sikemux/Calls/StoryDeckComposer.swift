import SwiftUI

struct StoryDeckComposerBar: View {
    let core: String
    let call: PersonCall
    @Bindable var draft: CallDraft
    let canAnswer: Bool
    var problem: String?
    let report: (String?) -> Void
    var onEngagedChange: (Bool) -> Void = { _ in }

    @StateObject private var focus = ComposerFocus()

    private var hasPick: Bool { !draft.explicitChosen.isEmpty }

    var body: some View {
        let hasText = !draft.typed.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let hasFiles = !draft.attachments.isEmpty
        let open = canAnswer && !draft.sending
        let canSend = open && (hasPick || hasText)
        DraftReplyComposer(
            draft: draft.composer,
            focus: focus,
            target: .ask(core: core, callId: call.id, agentId: call.asker.agentId),
            hint: StoryDeckRules.composerHint(call),
            canSend: canSend,
            onSend: answer,
            onProblem: { report($0) },
            problem: problem ?? (canAnswer ? nil : CallWords.notConnected),
            busy: draft.sending,
            enabled: canAnswer,
            allowSendTapWhenDim: hasFiles && !canSend && canAnswer,
            onEngagedChange: onEngagedChange,
            askInChat: AskInChat(enabled: open && (hasText || hasFiles), action: askInChat)
        )
        // Each ask gets a composer of its own, so swiping on starts at rest.
        .id(call.id)
        .onChange(of: draft.typed) { _, _ in
            if problem != nil { report(nil) }
        }
    }

    /// Puts the words in the asker's chat and leaves the ask open.
    private func askInChat() {
        guard canAnswer, !draft.sending else { return }
        report(nil)
        StoryDeckSession.shared.sendNoteWithoutApproving(
            core: core, call: call, text: draft.typed, attachments: draft.attachments,
            onDone: empty, onError: { report($0) }
        )
    }

    private func answer() {
        let trimmed = draft.typed.trimmingCharacters(in: .whitespacesAndNewlines)
        let files = draft.attachments
        guard canAnswer, !draft.sending else { return }
        guard hasPick || !trimmed.isEmpty else {
            if !files.isEmpty {
                Haptics.failure()
                report(call.options.isEmpty ? CallWords.filesNeedWords : CallWords.filesNeedChoiceOrWords)
            }
            return
        }
        report(nil)
        Keyboard.dismiss()
        guard hasPick else {
            empty()
            let handle = call.asker.name.replacingOccurrences(of: "@", with: "")
            StoryDeckSession.shared.commitWithUndo(
                core: core,
                call: call,
                params: AnswerCallParams(id: call.id, words: trimmed),
                summary: String(localized: "Sent your answer to @\(handle)"),
                attachments: files
            )
            return
        }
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
    }

    private func empty() {
        draft.composer.clear()
        focus.clear()
    }
}
