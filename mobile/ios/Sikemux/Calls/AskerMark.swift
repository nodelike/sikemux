import SwiftUI

/// An agent's mark where a call or a row names it: the project's chief wears Sikemux's S in the accent, any other
/// agent its own face, and a human teammate their initial.
struct AskerMark: View {
    @Environment(\.palette) private var palette
    let agentId: String
    let provider: String
    var name = ""
    var chief = false
    var turn: TurnState?
    var asking = false
    var size: CGFloat = 20

    var body: some View {
        if chief {
            ChiefMark(size: size, color: palette.accent)
        } else if agentId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            let initial =
                name.trimmingCharacters(in: .whitespacesAndNewlines).first.map { String($0).uppercased() } ?? "?"
            Text(initial)
                .font(Theme.ui(max(9, size * 0.52), .semibold))
                .foregroundStyle(palette.secondary)
                .frame(width: size, height: size)
                .background(Circle().fill(palette.raised))
                .overlay(Circle().strokeBorder(palette.border, lineWidth: 1))
        } else {
            AgentFaceView(agentId: agentId, provider: provider, turn: turn, asking: asking, size: size)
                .frame(width: size, height: size)
        }
    }
}

/// A teammate's chip on an ask raised by a human share (no agent chat to open, no `@` prefix).
struct TeammatePill: View {
    @Environment(\.palette) private var palette
    let name: String
    var size: CGFloat = 13

    var body: some View {
        HStack(spacing: 5) {
            AskerMark(agentId: "", provider: "", name: name, size: size + 1)
            Text(name).lineLimit(1)
        }
        .font(Theme.ui(size, .medium))
        .foregroundStyle(palette.ink)
        .padding(.leading, 4)
        .padding(.trailing, 6)
        .frame(height: size + 8)
        .background(palette.active, in: RoundedRectangle(cornerRadius: Radius.control * 0.5))
        .accessibilityLabel(name)
    }
}
