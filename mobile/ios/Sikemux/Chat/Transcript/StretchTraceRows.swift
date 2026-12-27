import SwiftUI

extension WakeEntry {
    /// An entry this build knows how to draw.
    var draws: Bool {
        switch self {
        case .thought, .tool, .subagent: true
        case .unknown, .unrecognised: false
        }
    }

    var partId: String {
        switch self {
        case .thought(let thought): thought.partId
        case .tool(let tool): tool.partId
        case .subagent(let subagent): subagent.partId
        case .unknown, .unrecognised: ""
        }
    }

    /// The row an entry's part is on.
    var rowId: String? {
        switch self {
        case .thought(let thought): thought.rowId
        case .tool(let tool): tool.rowId
        case .subagent(let subagent): subagent.rowId
        case .unknown, .unrecognised: nil
        }
    }
}

/// A wake's thoughts, calls and subagents, one flat row each, in the order they happened.
struct WakeEntries: View {
    @Environment(TranscriptContext.self) private var context
    let entries: [WakeEntry]
    /// How wide the column of the calls' verbs is, down the whole trace.
    let verb: CGFloat

    var body: some View {
        let calls = calls
        VStack(alignment: .leading, spacing: 0) {
            ForEach(entries, id: \.partId) { entry in
                switch entry {
                case .thought(let thought):
                    TraceThought(id: thought.partId, text: thought.text, md: nil, live: false)
                        .traceMark(.dot, middle: TraceColumns.proseMiddle)
                        .padding(.top, entry.partId == entries.first?.partId ? 0 : TraceColumns.thoughtAbove)
                case .tool(let tool):
                    TraceCall(entry: tool, part: calls[tool.toolCallId], width: verb)
                        .traceMark(.tick, middle: TraceColumns.callMiddle)
                case .subagent(let subagent):
                    SubagentRow(
                        sessionId: subagent.sessionId, name: subagent.name, task: subagent.task, state: subagent.state
                    )
                    .traceMark(.tick, middle: TraceColumns.callMiddle)
                case .unknown, .unrecognised: EmptyView()
                }
            }
        }
    }

    /// The wake's calls, by call, as their rows hold them: a call's icon, colour and what it did are read from there.
    private var calls: [String: ToolPart] {
        var rows = Set<String>()
        for entry in entries {
            if case .tool(let tool) = entry { rows.insert(tool.rowId) }
        }
        guard !rows.isEmpty else { return [:] }
        var found: [String: ToolPart] = [:]
        // A wake's rows stand together, and most opened traces are near the end.
        for row in context.messages().reversed() where rows.contains(row.id) {
            for part in row.parts {
                if case .tool(let call) = part { found[call.tool.toolCallId] = call }
            }
            rows.remove(row.id)
            if rows.isEmpty { break }
        }
        return found
    }
}
