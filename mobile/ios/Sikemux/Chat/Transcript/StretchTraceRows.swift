import SwiftUI

extension WakeEntry {
    /// An entry this build knows how to draw.
    var draws: Bool {
        switch self {
        case .thought, .tool, .subagent: true
        case .unknown, .unrecognised: false
        }
    }

    fileprivate var partId: String {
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
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let entries: [WakeEntry]
    let whole: Bool
    /// How wide the column of the calls' words is, down the whole trace.
    let word: CGFloat

    var body: some View {
        let calls = calls
        VStack(alignment: .leading, spacing: 0) {
            ForEach(entries, id: \.partId) { entry in
                switch entry {
                case .thought(let thought): ThoughtTraceRow(entry: thought, whole: whole, word: word)
                case .tool(let tool): ToolTraceRow(entry: tool, part: calls[tool.toolCallId], word: word)
                case .subagent(let subagent):
                    CallLine(
                        icon: Icons.agentLine, color: palette.tertiary, word: String(localized: "agent"), width: word,
                        time: ChatWords.subagent(subagent.state)
                    ) {
                        let name = ChatDetailFolding.resumedHandle(chatName: subagent.name, fallback: nil) ?? ""
                        Text(verbatim: "\(name) \(subagent.task)".trimmingCharacters(in: .whitespaces))
                            .font(Theme.mono(11.5)).foregroundStyle(palette.secondary).lineLimit(1)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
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

/// The columns every entry of a wake keeps: a call's icon, its word, then what it was.
enum TraceColumns {
    static let icon: CGFloat = 14
    static let gap: CGFloat = 8
    /// Room for `902ms`, so the kinds of tool before it stand in one column down the trace.
    static let took: CGFloat = 32

    /// The column of the calls' words, cut for the longest among `wakes` so what they were about starts on one line.
    static func word(_ wakes: [WorkWake]) -> CGFloat {
        let longest = wakes.flatMap { $0.entries ?? [] }.map { entry in
            if case .tool(let tool) = entry { tool.verb.count } else { 0 }
        }
        return CGFloat(min(9, max(4, longest.max() ?? 0))) * 6.9 + 1
    }
}

/// A call's line in a wake, as its own row draws it: its icon and word in the colour of what it did, what it was
/// about, then the kind of tool it was and how long it took.
private struct CallLine<About: View>: View {
    @Environment(\.palette) private var palette
    let icon: IconDef
    let color: Color
    let word: String
    let width: CGFloat
    var kind: String?
    let time: String?
    @ViewBuilder let about: About

    var body: some View {
        HStack(spacing: TraceColumns.gap) {
            IconView(icon: icon, size: 12).foregroundStyle(color)
                .frame(width: TraceColumns.icon, alignment: .leading)
            Text(verbatim: word).font(Theme.mono(11.5)).foregroundStyle(color).lineLimit(1)
                .frame(width: width, alignment: .leading)
            about
            HStack(spacing: TraceColumns.gap) {
                if let kind { Text(verbatim: kind) }
                Text(verbatim: time ?? "").frame(minWidth: TraceColumns.took, alignment: .trailing)
            }
            .font(Theme.mono(10.5)).foregroundStyle(palette.tertiary).lineLimit(1).fixedSize()
        }
        .frame(minHeight: 22)
    }
}

/// A thought of a wake, muted and kept to two lines until `more` opens it where it is. It has no icon: its kind starts
/// where a call's icon does, and its words where what a call was about does.
private struct ThoughtTraceRow: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let entry: WakeEntry.Thought
    let whole: Bool
    let word: CGFloat

    var body: some View {
        let key = Folds.more(entry.partId)
        if whole {
            row(lines: nil, toggle: nil)
        } else if context.folds.isOpen(key, false) {
            Button {
                context.folds.set(key, false)
            } label: {
                row(lines: nil, toggle: String(localized: "less")).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        } else {
            // Offered two lines of room, the whole thought is drawn where it fits and `more` only where it does not.
            Offered(height: 44) {
                ViewThatFits(in: .vertical) {
                    row(lines: nil, toggle: nil)
                    Button {
                        context.folds.set(key, true)
                    } label: {
                        row(lines: 2, toggle: String(localized: "more")).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
        }
    }

    private func row(lines: Int?, toggle: String?) -> some View {
        // `more` sits on the thought's last line.
        HStack(alignment: .lastTextBaseline, spacing: TraceColumns.gap) {
            HStack(alignment: .firstTextBaseline, spacing: TraceColumns.gap) {
                Text("thought").font(Theme.mono(10.5)).foregroundStyle(palette.tertiary).lineLimit(1)
                    .frame(width: TraceColumns.icon + TraceColumns.gap + word, alignment: .leading)
                Text(verbatim: entry.text).font(Theme.ui(12)).lineSpacing(18 - 12 * 1.2)
                    .foregroundStyle(palette.tertiary).lineLimit(lines)
                    .multilineTextAlignment(.leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let toggle {
                Text(verbatim: toggle).font(Theme.ui(11.5, .medium)).foregroundStyle(palette.secondary)
            }
        }
        .frame(minHeight: 18)
        .padding(.vertical, 2)
    }
}

/// Offers its one view no more than `height`, so a `ViewThatFits` inside can tell whether its words run past it.
private struct Offered: Layout {
    let height: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        subviews.first?.sizeThatFits(ProposedViewSize(width: proposal.width, height: height)) ?? .zero
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(
            at: bounds.origin, proposal: ProposedViewSize(width: bounds.width, height: height))
    }
}

/// A call of a wake as one flat row. A call that kept its output or its change opens it under the row.
private struct ToolTraceRow: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let entry: WakeEntry.Tool
    let part: ToolPart?
    let word: CGFloat

    var body: some View {
        let key = Folds.call(entry.toolCallId)
        let opens = entry.hasDetail == true && part?.opens == true
        let open = opens && context.folds.isOpen(key, false)
        VStack(alignment: .leading, spacing: 0) {
            if opens {
                Button {
                    Haptics.select()
                    context.folds.set(key, !open)
                } label: {
                    row.padding(.horizontal, 6).contentShape(Rectangle())
                }
                .buttonStyle(ActiveFill(radius: 5))
                .padding(.horizontal, -6)
                .accessibilityLabel("\(entry.verb) \(entry.target)".trimmingCharacters(in: .whitespaces))
                .accessibilityValue(open ? "expanded" : "collapsed")
            } else {
                row
            }
            if open, let part {
                // Under what the call was about, past its icon and word.
                ToolDetailView(part: part, command: part.command, group: "trace")
                    .padding(.leading, TraceColumns.icon + word + 2 * TraceColumns.gap)
                    .padding(.top, 3)
                    .padding(.bottom, 5)
            }
        }
    }

    private var row: some View {
        let (icon, color) = part.map { toolLook($0.tool, palette) } ?? (Icons.agentLine, palette.tertiary)
        let times = entry.times.flatMap { $0 > 1 ? "×\($0)" : nil }
        return CallLine(
            icon: icon, color: color, word: entry.verb, width: word,
            kind: [times, entry.category].compactMap { $0 }.joined(separator: " "),
            time: entry.took.map { ChatWords.duration(ms: Double($0)) }
        ) {
            if let part {
                ToolAbout(tool: part.tool)
            } else {
                Text(verbatim: [entry.target, entry.detail].compactMap { $0 }.joined(separator: " "))
                    .font(Theme.mono(11.5)).foregroundStyle(palette.secondary).lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}
