import SwiftUI
import UIKit

/// One call on a page of its own, as the Mac opens a call in its own tab: the call as the page's content, and the
/// composer it is answered with at the bottom.
struct CallScreen: View {
    @Environment(\.dismiss) private var dismiss
    let core: String
    let id: String
    @State private var shown: PersonCall?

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
            StoryDeckView(
                items: deckItems,
                snoozed: snoozed.map { (core: core, call: $0) },
                initialCallId: id,
                coreScope: core,
                onBack: { dismiss() }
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
    }

    private enum Standing { case waiting, snoozed, gone }

    /// Whether the call waits, is snoozed or is gone: snoozing or answering it takes the page back to the list.
    private static func standing(_ call: PersonCall?) -> Standing {
        guard let call else { return .gone }
        return call.snoozed ? .snoozed : .waiting
    }
}
