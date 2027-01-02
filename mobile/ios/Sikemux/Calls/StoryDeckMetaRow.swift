import SwiftUI

struct StoryDeckMetaRow: View {
    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    let core: String
    let call: PersonCall
    let canSnooze: Bool
    let onOpenChat: () -> Void
    let onSnooze: () -> Void

    var body: some View {
        let hasAgent = CallWords.hasAskerAgent(call)
        let asker =
            crew?.agent(call.asker.agentId)
            ?? Crew.Named(
                id: call.asker.agentId,
                written: call.asker.name.hasPrefix("@") ? call.asker.name : "@\(call.asker.name)",
                chief: call.asker.chief == true,
                provider: call.asker.cli,
                face: nil,
                project: nil
            )
        HStack(spacing: 6) {
            HStack(spacing: 6) {
                if hasAgent {
                    AgentPill(agent: asker, size: 13)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .layoutPriority(1)
                } else {
                    TeammatePill(name: CallWords.askerLabel(call), size: 13)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                if hasAgent, let place = Hub.shared.live(core).view?.place(at: call.project) {
                    PlaceLabel(place: place, font: Theme.ui(12.5), color: palette.secondary)
                }
                Text(call.isUpdating ? CallWords.updating : Format.age(Format.date(millis: call.raisedAt)))
                    .font(Theme.ui(12.5))
                    .monospacedDigit()
                    .foregroundStyle(palette.tertiary)
                    .fixedSize()
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)

            if hasAgent {
                Button(action: onOpenChat) {
                    Text(CallWords.openChat)
                        .font(Theme.ui(12.5, .medium))
                        .foregroundStyle(palette.secondary)
                        .lineLimit(1)
                        .fixedSize()
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(palette.composer))
                        .overlay(
                            RoundedRectangle(cornerRadius: 14, style: .continuous)
                                .strokeBorder(palette.border, lineWidth: 1)
                        )
                }
                .buttonStyle(PressFade())
            }
            if canSnooze {
                Button {
                    Haptics.select()
                    onSnooze()
                } label: {
                    IconView(icon: Icons.clock, size: 16)
                        .foregroundStyle(palette.secondary)
                        .frame(width: 30, height: 30)
                        .contentShape(Circle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Snooze ask")
            }
        }
        .frame(maxWidth: .infinity)
    }
}
