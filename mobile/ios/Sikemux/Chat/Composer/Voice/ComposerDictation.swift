import SwiftUI

extension Composer {
    /// Wraps the composer card with dictation error notices and switches the input to the live dictation panel.
    func dictationCard<Attachments: View, Input: View>(
        focused: Bool,
        borderColor: Color?,
        draft: String,
        @ViewBuilder attachments: () -> Attachments,
        @ViewBuilder input: () -> Input
    ) -> some View {
        ComposerCard(focused: focused || dictation.active, borderColor: borderColor) {
            if let problem = dictation.problem {
                DictationNotice(problem: problem) { dictation.problem = nil }
            }
            attachments()
            if dictation.active {
                DictationPanel(
                    dictation: dictation, draft: draft,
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
                input()
            }
        }
    }

    var micButton: some View {
        MicButton {
            UIApplication.shared.sendAction(
                #selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
            dictation.start()
        }
        .fixedSize()
    }

    /// Ends listening and adds what was heard to the draft, sending it when asked.
    func finishDictation(thenSend: Bool = false) {
        if dictation.phase == .starting { dictation.cancel() }
        guard dictation.phase == .listening else { return }
        dictation.finish { words in
            session.setDraft(Dictation.joined(session.draftText, words))
            if thenSend { send() }
        }
    }
}

private struct DictationLifecycle: ViewModifier {
    @Environment(\.scenePhase) private var scenePhase
    let dictation: Dictation
    let session: ChatSession
    let onFinish: () -> Void

    func body(content: Content) -> some View {
        content
            .onChange(of: dictation.pending) { _, words in
                guard let words else { return }
                dictation.pending = nil
                session.setDraft(Dictation.joined(session.draftText, words))
            }
            .onChange(of: scenePhase) { _, phase in
                if phase != .active { onFinish() }
            }
            .onChange(of: session.agentId) { dictation.cancel() }
            .onDisappear { onFinish() }
    }
}

extension View {
    func dictationLifecycle(_ dictation: Dictation, session: ChatSession, onFinish: @escaping () -> Void) -> some View {
        modifier(DictationLifecycle(dictation: dictation, session: session, onFinish: onFinish))
    }
}
