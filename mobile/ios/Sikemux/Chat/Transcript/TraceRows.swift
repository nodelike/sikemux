import SwiftUI

/// The columns opened work keeps, whatever it was: the line's mark over the spine, then a call's icon, its verb and
/// what it was about.
enum TraceColumns {
    /// As wide as the mark on the line work folds behind, so the spine drops from it.
    static let slot: CGFloat = 17
    static let gap: CGFloat = 8
    static let icon: CGFloat = 14
    /// Room for `1m 12s`.
    static let time: CGFloat = 34
    /// Where rows start beside the spine.
    static let inset = slot + gap

    /// The column of the calls' verbs, cut for the longest among them so what they were about starts on one line.
    static func verb(_ longest: Int) -> CGFloat { CGFloat(min(10, max(4, longest))) * 6.9 + 1 }

    static func verb(_ wakes: [WorkWake]) -> CGFloat {
        let longest = wakes.flatMap { $0.entries ?? [] }.map { entry in
            if case .tool(let tool) = entry { tool.verb.count } else { 0 }
        }
        return verb(longest.max() ?? 0)
    }

    static func verb(_ parts: [ChatPart]) -> CGFloat {
        var longest = 0
        for case .tool(let part) in parts { longest = max(longest, ChatWords.toolKind(part.tool).count) }
        return verb(longest)
    }

    /// Down the middle of the mark, on whole pixels so it stays one crisp line.
    static func spine(scale: CGFloat) -> CGFloat { ((slot - 1) / 2 * scale).rounded() / scale }
}

extension View {
    /// Stands a row of opened work beside the spine, which each row draws its own length of.
    func besideSpine(_ on: Bool) -> some View { modifier(BesideSpine(on: on)) }
}

private struct BesideSpine: ViewModifier {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    let on: Bool

    func body(content: Content) -> some View {
        content
            .padding(.leading, on ? TraceColumns.inset : 0)
            .background(alignment: .leading) {
                if on {
                    Rectangle().fill(palette.borderStrong).frame(width: 1)
                        .padding(.leading, TraceColumns.spine(scale: scale))
                }
            }
    }
}

/// One call as a flat row: its icon and verb in the colour of what it did, what it was about, how often and how long. A
/// call that kept its output or its change opens it under the row.
struct TraceCall: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    /// The call as its own row holds it, or nil where a wake names one whose row is not here.
    let part: ToolPart?
    private let callId: String
    private let verb: String
    /// What it was about, in words.
    private let said: String
    private let kind: String?
    private let times: Int
    private let took: Int?
    private let keeps: Bool
    /// How wide the column of verbs is.
    private let width: CGFloat

    init(part: ToolPart, width: CGFloat) {
        self.part = part
        callId = part.tool.toolCallId
        verb = ChatWords.toolKind(part.tool)
        said = [part.tool.row.target, part.tool.row.detail].compactMap { $0 }.joined(separator: " ")
        kind = part.tool.row.family.flatMap { $0 == .other || $0 == .unknown ? nil : $0.rawValue }
        times = part.tool.row.times ?? 1
        took = part.startedAt.flatMap { began in part.endedAt.map { $0 - began } }
        keeps = part.opens
        self.width = width
    }

    init(entry: WakeEntry.Tool, part: ToolPart?, width: CGFloat) {
        self.part = part
        callId = entry.toolCallId
        verb = entry.verb
        said = [entry.target, entry.detail].compactMap { $0 }.joined(separator: " ")
        kind = entry.category
        times = entry.times ?? 1
        took = entry.took
        keeps = entry.hasDetail == true && part?.opens == true
        self.width = width
    }

    var body: some View {
        let open = keeps && context.folds.isOpen(Folds.call(callId), false)
        VStack(alignment: .leading, spacing: 0) {
            if keeps {
                Button {
                    Haptics.select()
                    context.fold(Folds.call(callId), !open)
                } label: {
                    row.padding(.horizontal, 6).contentShape(Rectangle())
                }
                .buttonStyle(ActiveFill(radius: 6))
                .padding(.horizontal, -6)
                .accessibilityLabel(label)
                .accessibilityValue(open ? "expanded" : "collapsed")
            } else if part?.tool.row.agents?.isEmpty == false {
                row
            } else {
                row.accessibilityElement(children: .ignore).accessibilityLabel(label)
            }
            if open, let part {
                ToolDetailView(part: part, command: part.command, group: "trace")
                    .padding(.leading, TraceColumns.icon + TraceColumns.gap)
                    .padding(.top, 2)
                    .padding(.bottom, 8)
            }
        }
        .opacity(part?.tool.status == .cancelled ? 0.6 : 1)
    }

    private var label: String {
        let words = [kind, "\(verb) \(said)".trimmingCharacters(in: .whitespaces)].compactMap { $0 }
            .joined(separator: ", ")
        if part?.tool.status == .failed { return String(localized: "\(words), failed") }
        return part?.tool.running == true ? String(localized: "\(words), running") : words
    }

    private var row: some View {
        let (icon, color) = part.map { toolLook($0.tool, palette) } ?? (Icons.agentLine, palette.tertiary)
        return HStack(spacing: TraceColumns.gap) {
            IconView(icon: icon, size: 13).foregroundStyle(color)
                .frame(width: TraceColumns.icon, alignment: .leading)
            Text(verbatim: verb).font(Theme.mono(11.5)).foregroundStyle(color)
                .frame(width: width, alignment: .leading)
            if let part {
                ToolAbout(tool: part.tool)
            } else {
                Text(verbatim: said).font(Theme.mono(11.5)).foregroundStyle(palette.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if times > 1 { faint("×\(times)").fixedSize() }
            time
        }
        .lineLimit(1)
        .frame(minHeight: 32)
    }

    @ViewBuilder private var time: some View {
        Group {
            if let part, part.tool.running, let since = part.startDate {
                LiveSeconds(since: since, font: Theme.mono(10.5), color: palette.inkFaint)
            } else if part?.tool.status == .cancelled {
                faint(String(localized: "stopped"))
            } else if let took, took >= 1000 {
                faint(ChatWords.duration(ms: Double(took)))
            } else if times > 1 {
                faint("")
            }
        }
        .fixedSize()
        .frame(minWidth: TraceColumns.time, alignment: .trailing)
    }

    private func faint(_ words: String) -> some View {
        Text(verbatim: words).font(Theme.mono(10.5)).foregroundStyle(palette.inkFaint)
    }
}

/// A thought as quiet prose from where the calls' verbs start, held to two lines until `more` opens it where it is.
/// `Full` shows it whole.
struct TraceThought: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let id: String
    let text: String
    let md: PartTree?
    let live: Bool

    /// Past this many characters no screen holds a thought in two lines, so it is not measured.
    private static let measured = 400

    var body: some View {
        let key = Folds.more(id)
        let plain = md.map { $0.blocks.map { visibleText($0) }.joined(separator: " ") } ?? text
        Group {
            if context.detail == .full {
                whole
            } else if context.folds.isOpen(key, false) {
                VStack(alignment: .leading, spacing: 2) {
                    whole
                    toggle(String(localized: "less")) { context.fold(key, false) }
                }
            } else if plain.count > Self.measured {
                short(plain, key)
            } else {
                // Offered two lines of room, the whole thought is drawn where it fits and `more` only where it does not.
                Offered(height: 40) {
                    ViewThatFits(in: .vertical) {
                        words(plain)
                        short(plain, key)
                    }
                }
            }
        }
        .padding(.leading, TraceColumns.icon + TraceColumns.gap)
        .padding(.vertical, 5)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var whole: some View {
        LongText(id: id, text: text, md: md, live: live, style: .thought(palette)).textSelection(.enabled)
    }

    private func words(_ plain: String) -> some View {
        Text(verbatim: plain).font(Theme.ui(12.5)).lineSpacing(ProseStyle.thought(palette).spacing)
            .foregroundStyle(palette.tertiary).multilineTextAlignment(.leading).textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func short(_ plain: String, _ key: String) -> some View {
        HStack(alignment: .lastTextBaseline, spacing: TraceColumns.gap) {
            words(plain).lineLimit(2)
            toggle(String(localized: "more")) { context.fold(key, true) }
        }
    }

    private func toggle(_ word: String, _ act: @escaping () -> Void) -> some View {
        Button(action: act) {
            Text(verbatim: word).font(Theme.ui(12, .medium)).foregroundStyle(palette.secondary)
                .contentShape(Rectangle().inset(by: -12))
        }
        .buttonStyle(.plain)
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
