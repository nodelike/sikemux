import SwiftUI

/// What a quiet stretch did, in place under its line: each background wake by what woke the agent, then that wake's
/// thoughts and calls as flat rows, all on one hairline.
struct StretchTrace: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    let stretch: WorkStretch
    let detail: ChatDetail

    var body: some View {
        let word = TraceColumns.word(stretch.wakes ?? [])
        VStack(alignment: .leading, spacing: 9) {
            ForEach(stretch.wakes ?? [], id: \.id) { wake in
                WakeView(wake: wake, detail: detail, word: word)
            }
        }
        .padding(.top, 4)
        .padding(.bottom, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .backgroundPreferenceValue(SpineNodes.self) { nodes in
            GeometryReader { size in
                // Down the middle of the marks, on whole pixels so it stays one crisp line.
                Spine(nodes: nodes.map { size[$0] }, x: ((WakeNode.width - 1) / 2 * scale).rounded() / scale)
                    .fill(palette.borderStrong)
            }
        }
    }
}

/// Where each wake's node stands in the trace, so the hairline stops at it.
private struct SpineNodes: PreferenceKey {
    static var defaultValue: [Anchor<CGRect>] { [] }
    static func reduce(value: inout [Anchor<CGRect>], nextValue: () -> [Anchor<CGRect>]) { value += nextValue() }
}

/// The one hairline down the middle of a trace's nodes. It is left out behind each node rather than painted over
/// there, as a host's pane may be a picture, which a patch of plain ground would show on.
private struct Spine: Shape {
    let nodes: [CGRect]
    let x: CGFloat

    func path(in rect: CGRect) -> Path {
        var path = Path()
        var top = rect.minY + 12
        let end = rect.maxY - 16
        for node in nodes.sorted(by: { $0.minY < $1.minY }) {
            let until = min(node.minY, end)
            if until > top { path.addRect(CGRect(x: x, y: top, width: 1, height: until - top)) }
            top = max(top, node.maxY)
        }
        if end > top { path.addRect(CGRect(x: x, y: top, width: 1, height: end - top)) }
        return path
    }
}

private struct WakeView: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let wake: WorkWake
    let detail: ChatDetail
    let word: CGFloat

    var body: some View {
        let entries = (wake.entries ?? []).filter(\.draws)
        let key = Folds.wake(wake.id)
        // `Compact` keeps a wake to its line until it is tapped; a stretch opened in `Quiet`, and `Full`, show them all.
        let open = detail != .compact || context.folds.isOpen(key, false)
        VStack(alignment: .leading, spacing: 3) {
            if detail == .compact, !entries.isEmpty {
                Button {
                    Haptics.select()
                    context.folds.set(key, !open)
                } label: {
                    head.padding(.horizontal, 6).contentShape(Rectangle())
                }
                .buttonStyle(ActiveFill(radius: 6))
                .padding(.horizontal, -6)
                .accessibilityValue(open ? "expanded" : "collapsed")
            } else {
                head
            }
            if open, !entries.isEmpty {
                WakeEntries(entries: entries, whole: detail == .full, word: word)
                    .padding(.leading, WakeNode.width + 8)
            }
        }
    }

    /// A line for each thing that woke the agent, the last one carrying how the wake went.
    private var head: some View {
        let causes: [WakeCause?] = wake.causes.flatMap { $0.isEmpty ? nil : $0 } ?? [nil]
        return VStack(alignment: .leading, spacing: 3) {
            ForEach(Array(causes.enumerated()), id: \.offset) { at, cause in
                HStack(spacing: 8) {
                    WakeNode(cause: cause)
                    WakeTitle(cause: cause).frame(maxWidth: .infinity, alignment: .leading)
                    if at == causes.count - 1 { meta }
                }
                .frame(height: 20)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var meta: some View {
        HStack(spacing: 8) {
            if wake.replied == true {
                Text("replied").font(Theme.ui(11.5, .medium)).foregroundStyle(palette.secondary)
            }
            if let at = wake.at {
                Text(ChatWords.timeOfDay(at)).font(Theme.mono(10.5)).foregroundStyle(palette.inkFaint)
            }
            if let took = wake.took {
                Text(ChatWords.duration(ms: Double(took))).font(Theme.mono(10.5)).foregroundStyle(palette.tertiary)
                    .frame(minWidth: TraceColumns.took, alignment: .trailing)
            }
        }
        .lineLimit(1)
        .fixedSize()
    }
}

/// What woke the agent, as its mark on the hairline: a trigger's timer, the sender's own mark, Sikemux's S, or a dot
/// for a cause this build does not know.
private struct WakeNode: View {
    /// As wide as the mark on the line a stretch folds behind, so the hairline drops from it.
    static let width: CGFloat = 17

    @Environment(\.palette) private var palette
    @Environment(\.crew) private var crew
    let cause: WakeCause?

    var body: some View {
        Group {
            switch cause?.kind {
            case .trigger:
                IconView(icon: Icons.timer, size: 12.5).foregroundStyle(palette.cmd)
            case .mail:
                AgentFaceView(
                    agentId: cause?.agentId, provider: cause?.cli ?? crew?.agent(cause?.agentId)?.provider ?? "",
                    name: cause?.name, size: 12.5)
            case .sikemux:
                ChiefMark(size: 12.5, color: palette.accent)
            default:
                Circle().fill(palette.inkFaint).frame(width: 5, height: 5)
            }
        }
        .frame(width: Self.width, height: 18)
        .anchorPreference(key: SpineNodes.self, value: .bounds) { [$0] }
        .accessibilityHidden(true)
    }
}

private struct WakeTitle: View {
    @Environment(\.palette) private var palette
    let cause: WakeCause?

    var body: some View {
        let known = cause.flatMap { $0.kind == .unknown ? nil : $0 }
        let sender = known.flatMap { cause in
            cause.kind == .trigger ? nil : ChatDetailFolding.resumedHandle(chatName: cause.name, fallback: nil)
        }
        HStack(spacing: 5) {
            if let sender {
                Text(sender).font(Theme.ui(12.5)).foregroundStyle(palette.tertiary).layoutPriority(1)
            }
            Text(known?.title ?? String(localized: "Background wake"))
                .font(Theme.ui(12.5, .medium)).foregroundStyle(palette.secondary)
        }
        .lineLimit(1)
    }
}

extension Folds {
    /// What a quiet stretch's trace opens: a wake's entries in `Compact`, a long thought, and what a call did.
    static func wake(_ id: String) -> String { "wake:\(id)" }
    static func more(_ part: String) -> String { "more:\(part)" }
    static func call(_ id: String) -> String { "call:\(id)" }
}
