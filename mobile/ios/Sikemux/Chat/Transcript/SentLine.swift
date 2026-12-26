import SwiftUI

/// A message an agent sent others at the end of its turn, as on the Mac: one line a tap opens onto what it said.
struct SentLine: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let id: String
    let row: ToolRow
    let sent: PartTree

    var body: some View {
        let open = context.folds.isOpen("sent/\(id)", false)
        VStack(alignment: .leading, spacing: 0) {
            Button {
                Haptics.select()
                withAnimation(.easeOut(duration: 0.16)) {
                    context.folds.set("sent/\(id)", !open)
                }
            } label: {
                HStack(spacing: 6) {
                    FoldChevron(open: open)
                    Text("Sent to").font(Theme.ui(12.5, .semibold)).foregroundStyle(palette.ink).fixedSize()
                    if let agents = row.agents, !agents.isEmpty {
                        AgentPills(row: row, agents: agents)
                    } else {
                        Text(row.target).font(Theme.ui(12.5)).foregroundStyle(palette.ink).lineLimit(1)
                    }
                    Text(row.detail ?? "").font(Theme.ui(12.5)).foregroundStyle(palette.inkDim).lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .layoutPriority(-1)
                }
                .frame(height: 28)
                .padding(.horizontal, 6)
                .contentShape(Rectangle())
            }
            .buttonStyle(ActiveFill(radius: 6))
            .padding(.horizontal, -6)
            .accessibilityLabel(
                String(localized: "Sent to \(row.target)") + (row.detail.map { ". \($0)" } ?? "")
            )
            .accessibilityValue(open ? "expanded" : "collapsed")
            if open {
                LetterFrame {
                    LongText(
                        id: id, text: "", md: sent, live: false,
                        style: ProseStyle(size: 14, lineHeight: 22, color: palette.ink)
                    )
                }
                .padding(.top, 6)
            }
        }
        .padding(.top, 6)
        .padding(.bottom, 2)
    }
}

struct FoldChevron: View {
    @Environment(\.palette) private var palette
    let open: Bool

    var body: some View {
        IconView(icon: Icons.chevron, size: 10)
            .foregroundStyle(palette.ink.mixed(with: palette.inkDim, 0.6))
            .opacity(0.7)
            .rotationEffect(.degrees(open ? 90 : 0))
    }
}
