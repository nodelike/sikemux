import SwiftUI

/// A subagent as one flat row: its mark, its name, its task and how it stands. A tap opens its own chat.
struct SubagentRow: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let sessionId: String
    let name: String
    let task: String?
    let state: SubagentState

    var body: some View {
        Button {
            Haptics.select()
            context.subagentShown = sessionId
        } label: {
            HStack(spacing: TraceColumns.gap) {
                AgentMark(provider: context.provider, size: 13).frame(width: TraceColumns.icon, alignment: .leading)
                Text(verbatim: name.asHandle).font(Theme.ui(12.5, .medium)).foregroundStyle(palette.ink)
                    .layoutPriority(1)
                Text(verbatim: task ?? "").font(Theme.ui(12.5)).foregroundStyle(palette.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                SubagentWord(state: state).fixedSize()
            }
            .lineLimit(1)
            .frame(minHeight: 32)
            .padding(.horizontal, 6)
            .contentShape(Rectangle())
        }
        .buttonStyle(ActiveFill(radius: 6))
        .padding(.horizontal, -6)
        .accessibilityLabel(
            [String(localized: "Subagent \(name.asHandle)"), task, ChatWords.subagent(state)].compactMap { $0 }
                .joined(separator: ", ")
        )
        .accessibilityHint("Opens its chat")
    }
}

extension SubagentRow {
    init(card: SubagentCard) {
        self.init(sessionId: card.sessionId, name: card.name, task: card.headline, state: card.state)
    }
}

extension SubagentCard {
    /// The model it runs on, the tokens it spent and the calls it made.
    var cost: String? {
        var pieces: [String] = model.map { [modelName($0)] } ?? []
        if let tokens, tokens > 0 { pieces.append(String(localized: "\(Format.tokens(tokens)) tokens")) }
        if calls > 0 { pieces.append(ChatWords.callCount(calls)) }
        return pieces.isEmpty ? nil : pieces.joined(separator: " · ")
    }
}

extension String {
    /// An agent's name with the at sign it always carries.
    fileprivate var asHandle: String { hasPrefix("@") ? self : "@\(self)" }
}

private struct SubagentWord: View {
    @Environment(\.palette) private var palette
    let state: SubagentState

    var body: some View {
        let word = ChatWords.subagent(state)
        switch state {
        case .running: Shimmer(text: word, font: Theme.ui(12), color: palette.inkDim)
        case .failed, .disconnected: Text(word).font(Theme.ui(12)).foregroundStyle(palette.danger)
        default: Text(word).font(Theme.ui(12)).foregroundStyle(palette.inkFaint)
        }
    }
}

/// A subagent's own chat over the one that started it: its task, then everything it did and said, newest in view while
/// it works.
struct SubagentSheet: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let sessionId: String

    var body: some View {
        let card = context.subagent(sessionId)
        let parts = (context.subagentRows[sessionId] ?? []).flatMap(\.parts)
        VStack(alignment: .leading, spacing: 0) {
            if let card { head(card) }
            Rectangle().fill(palette.ink.opacity(0.14)).frame(height: 1)
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if parts.isEmpty {
                        Text("No output yet.").font(Theme.ui(12.5)).foregroundStyle(palette.inkFaint)
                            .padding(.vertical, 6)
                    } else {
                        Parts(parts: parts, live: card?.state == .running, verb: TraceColumns.verb(parts))
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 10)
            }
            .defaultScrollAnchor(card?.state == .running ? .bottom : .top)
        }
        .id(sessionId)
    }

    private func head(_ card: SubagentCard) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: TraceColumns.gap) {
                AgentMark(provider: context.provider, size: 17)
                Text(verbatim: card.name.asHandle).font(Theme.ui(15, .semibold)).foregroundStyle(palette.ink)
                    .lineLimit(1).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
                SubagentWord(state: card.state)
            }
            Text(card.headline).font(Theme.ui(13)).foregroundStyle(palette.secondary).lineLimit(3)
            if let cost = card.cost {
                Text(cost).font(Theme.ui(12)).monospacedDigit().foregroundStyle(palette.inkFaint)
            }
        }
        .padding(.top, 4)
        .padding(.bottom, 12)
    }
}
