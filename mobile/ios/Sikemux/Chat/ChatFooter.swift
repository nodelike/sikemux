import SwiftUI

/// Below the last row: what waits to be sent, what the agent is doing or how its turn stands, and what went wrong.
struct TranscriptFooter: View {
    @Environment(TranscriptContext.self) private var context
    let session: ChatSession
    let core: String
    let agentId: String
    let provider: String
    let hostName: String
    let canAct: Bool
    let full: Bool
    let focus: ComposerFocus

    /// Opens the call the turn waits on, else the composer, which answers what is docked there.
    private func look(_ turn: TurnState) {
        if let call = HostCalls.of(core).open(in: nil).first(where: { $0.id == turn.call?.id }) {
            Router.shared.push(.call(core: core, call: call.id))
        } else {
            focus.request()
        }
    }

    var body: some View {
        let rows = session.rows
        let namedStep = rows.head.turn?.on != nil
        let activity =
            session.stoppingTurn
            ? Doing(String(localized: "Stopping"))
            : session.permissions.isEmpty && !namedStep ? ChatWords.doing(rows.head.activity) : nil
        let reachable = canAct && session.attached == .live && Hub.shared.live(core).isOpen
        let isQuiet = context.detail.normalized == .quiet
        let expandable = isQuiet && ChatDetailFolding.hasLiveWork(rows.messages, running: rows.running)
        let thoughtPeek = isQuiet ? ChatDetailFolding.liveThoughtPeek(rows.messages, running: rows.running) : nil
        VStack(alignment: .leading, spacing: 0) {
            if !rows.queued.isEmpty { QueuedLines(held: rows.queued) }
            if let activity {
                LivingActivityLine(
                    doing: activity,
                    since: session.turnSince,
                    expandable: expandable,
                    open: context.liveOpen,
                    thoughtPeek: thoughtPeek,
                    onToggle: expandable ? { context.liveOpen.toggle() } : nil
                )
            } else if let turn = rows.head.turn {
                TurnLine(
                    core: core, agentId: agentId, provider: provider, chief: rows.head.chief == true, turn: turn,
                    canAct: reachable,
                    docked: !HostCalls.of(core).queue(for: agentId).isEmpty, onLook: { look(turn) })
            }
            Trouble(session: session, provider: provider, hostName: hostName, canAct: reachable)
        }
        .padding(.bottom, 28)
    }
}
