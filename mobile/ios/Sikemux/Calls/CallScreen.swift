import SwiftUI
import UIKit

/// One call on a page of its own, as the Mac opens a call in its own tab: the call as the page's content, and the
/// composer it is answered with at the bottom.
struct CallScreen: View {
    @Environment(\.palette) private var palette
    @Environment(\.dismiss) private var dismiss
    let core: String
    let id: String
    @State private var shown: PersonCall?
    @State private var snoozing = false

    var body: some View {
        let calls = HostCalls.of(core)
        let open = calls.open(in: nil)
        let snoozed = calls.snoozed(in: nil)
        let held = open + snoozed
        let call = held.first { $0.id == id } ?? shown
        let deckItems: [StoryDeckItem] = {
            let base = open.map { StoryDeckItem(core: core, call: $0) }
            if let call, !base.contains(where: { $0.call.id == call.id }) {
                return [StoryDeckItem(core: core, call: call)] + base
            }
            return base
        }()
        Screen {
            Nav(call.map(CallWords.pageTitle) ?? CallWords.calls) {
                if let call, canAnswer {
                    if call.snoozed {
                        Button {
                            calls.snooze(call, until: nil)
                        } label: {
                            Text("Unsnooze").font(Theme.ui(14, .medium)).foregroundStyle(palette.secondary)
                                .padding(.horizontal, 12).frame(height: 40).contentShape(Rectangle())
                        }
                        .buttonStyle(PressFade())
                    } else {
                        IconButton(icon: Icons.clock, label: "Snooze") { snoozing = true }
                    }
                }
            }
            StoryDeckView(
                items: deckItems,
                snoozed: snoozed.map { (core: core, call: $0) },
                initialCallId: id,
                coreScope: core
            )
        }
        .watching(core)
        .onChange(of: Self.standing(held.first { $0.id == id }), initial: true) { before, now in
            if now != .gone && !(before == .waiting && now == .snoozed) {
                shown = held.first { $0.id == id }
            } else if shown != nil {
                dismiss()
            }
        }
        .sheet(shown: $snoozing) {
            if let call {
                AskSnoozeSheet(
                    core: core,
                    call: call,
                    nextDeckAtMs: StoryDeckSession.shared.nextDeckAtMs(core: core)
                ) { snoozing = false }
            }
        }
    }

    private enum Standing { case waiting, snoozed, gone }

    /// Whether the call waits, is snoozed or is gone: snoozing or answering it takes the page back to the list.
    private static func standing(_ call: PersonCall?) -> Standing {
        guard let call else { return .gone }
        return call.snoozed ? .snoozed : .waiting
    }

    private var watchOnly: Bool { Hub.shared.device(core)?.access == .watch }
    private var canAnswer: Bool { !watchOnly && Hub.shared.live(core).isOpen }
}

/// What a call is answered with at the bottom of its page: the shared reply composer, holding the note and files
/// that go with the choice made or, with none made, the person's own answer. A call for a secret takes it in a
/// hidden field.
struct CallComposer: View {
    let core: String
    let call: PersonCall
    @Bindable var draft: CallDraft
    let canAnswer: Bool
    var problem: String?
    let report: (String?) -> Void

    private var calls: HostCalls { HostCalls.of(core) }
    private var seen: Bool { true }
    private var ready: Bool { CallBody.ready(call, draft, canAnswer: canAnswer, seen: seen) }
    private var hasInput: Bool {
        !draft.typed.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !draft.attachments.isEmpty
    }

    var body: some View {
        let secret = call.secret == true
        ReplyComposer(
            text: Binding(
                get: { draft.typed },
                set: { next in
                    draft.typed = next
                    if problem != nil { report(nil) }
                }
            ),
            hint: CallWords.composerHint(call, chosen: draft.chosen(in: call)),
            canSend: ready && hasInput,
            onSend: send,
            attachments: draft.attachments,
            onAttach: { picked in
                draft.attachments.append(contentsOf: picked)
                if problem != nil { report(nil) }
            },
            onRemoveAttachment: { id in
                draft.attachments.removeAll { $0.id == id }
                if problem != nil { report(nil) }
            },
            onProblem: { report($0) },
            problem: problem ?? (canAnswer ? nil : CallWords.notConnected),
            secret: secret,
            secretFooter: secret && !draft.typed.isEmpty ? CallWords.hidden(draft.typed) : nil,
            busy: draft.sending,
            enabled: canAnswer,
            allowSendTapWhenDim: !draft.attachments.isEmpty && !ready && canAnswer,
            floating: true
        )
    }

    private func send() {
        if ready, let params = draft.answer(call) {
            report(nil)
            Haptics.tap()
            Keyboard.dismiss()
            calls.answer(call, params, report: { report($0) })
        } else if !draft.attachments.isEmpty && !draft.sending && canAnswer {
            Haptics.failure()
            report(call.options.isEmpty ? CallWords.filesNeedWords : CallWords.filesNeedChoiceOrWords)
        }
    }
}
