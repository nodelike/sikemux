import SwiftUI
import UIKit

/// One call on a page of its own, as the Mac opens a call in its own tab: the call as the page's content, and the
/// composer it is answered with at the bottom.
struct CallScreen: View {
    @Environment(\.palette) private var palette
    @Environment(\.dismiss) private var dismiss
    let core: String
    let id: String
    @State private var refused: String?
    @State private var shown: PersonCall?
    @State private var snoozing = false

    var body: some View {
        let calls = HostCalls.of(core)
        let open = calls.open(in: nil)
        let held = open + calls.snoozed(in: nil)
        let call = held.first { $0.id == id } ?? shown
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
            if let call {
                let draft = calls.draft(call)
                ScrollView {
                    CallBody(
                        core: core, call: call, draft: draft, canAnswer: canAnswer,
                        next: Self.next(after: call, in: open), report: { refused = $0 }
                    )
                    .padding(.horizontal, 18)
                    .padding(.top, 8)
                    .padding(.bottom, 24)
                    .tapPutsKeyboardAway()
                }
                .scrollDismissesKeyboard(.interactively)
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    if !watchOnly {
                        CallComposer(
                            core: core,
                            call: call,
                            draft: draft,
                            canAnswer: canAnswer,
                            problem: draft.sending ? nil : refused,
                            report: { refused = $0 }
                        )
                    }
                }
            } else {
                Text(CallWords.noCalls).font(Theme.ui(14)).foregroundStyle(palette.tertiary)
                    .frame(maxWidth: .infinity).padding(.vertical, 24)
            }
        }
        .onChange(of: Self.standing(held.first { $0.id == id }), initial: true) { before, now in
            if now != .gone && !(before == .waiting && now == .snoozed) {
                shown = held.first { $0.id == id }
            } else if shown != nil {
                dismiss()
            }
        }
        .sheet(shown: $snoozing) {
            if let call { AskSnoozeSheet(core: core, call: call) { snoozing = false } }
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

    /// The call after `call` among those waiting, round to the first; none when it is the only one.
    private static func next(after call: PersonCall, in open: [PersonCall]) -> PersonCall? {
        guard let at = open.firstIndex(where: { $0.id == call.id }), open.count > 1 else { return nil }
        return open[(at + 1) % open.count]
    }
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
    private var seen: Bool { call.kind != .production || calls.seen.contains(call.id) }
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
