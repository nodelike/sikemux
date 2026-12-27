import SwiftUI

/// What stands on the rail beside a line of opened work: a dot by a thought, a tick towards a call or anything else,
/// and a mark of its own by what woke the agent.
enum TraceMark {
    case dot, tick, node
}

/// Where the rail meets one mark.
private struct RailStop {
    let mark: TraceMark
    /// How far under the row's top its mark stands.
    let middle: CGFloat
    let row: Anchor<CGRect>

    static let dotGap: CGFloat = 5.5
}

private struct RailStops: PreferenceKey {
    static var defaultValue: [RailStop] { [] }
    static func reduce(value: inout [RailStop], nextValue: () -> [RailStop]) { value += nextValue() }
}

extension View {
    /// Marks a line that starts `TraceColumns.inset` past the rail's slot. The newest line of a running turn is `live`.
    func traceMark(_ mark: TraceMark, middle: CGFloat, live: Bool = false) -> some View {
        background(alignment: .topLeading) { RailMark(mark: mark, middle: middle, live: live) }
            .anchorPreference(key: RailStops.self, value: .bounds) {
                [RailStop(mark: mark, middle: middle, row: $0)]
            }
    }

    /// Leaves the rail open behind what stands on it.
    func traceNode() -> some View {
        anchorPreference(key: RailStops.self, value: .bounds) { [RailStop(mark: .node, middle: 0, row: $0)] }
    }

    /// Runs the rail behind the marks within. It starts at the first of them unless it runs on from above, and fades
    /// out where the work ends unless it runs on below.
    func traceRail(fromAbove: Bool, below: Bool) -> some View {
        modifier(TraceRail(fromAbove: fromAbove, below: below))
    }
}

private struct RailMark: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    let mark: TraceMark
    let middle: CGFloat
    let live: Bool

    var body: some View {
        let rail = TraceColumns.spine(scale: scale) - TraceColumns.inset
        switch mark {
        case .dot:
            Circle().fill(live ? palette.accent : palette.inkFaint).frame(width: 5, height: 5)
                .offset(x: rail + 0.5 - 2.5, y: middle - 2.5)
        case .tick:
            LinearGradient(
                colors: [live ? palette.accent.opacity(0.7) : palette.borderStrong, .clear],
                startPoint: .leading, endPoint: .trailing
            )
            .frame(width: 9, height: 1)
            .offset(x: rail + 1, y: middle - 0.5)
        case .node:
            EmptyView()
        }
    }
}

private struct TraceRail: ViewModifier {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    let fromAbove: Bool
    let below: Bool

    func body(content: Content) -> some View {
        content.backgroundPreferenceValue(RailStops.self) { stops in
            GeometryReader { size in
                let pieces = RailPiece.of(
                    stops.map { ($0.mark, $0.middle, size[$0.row]) }, height: size.size.height,
                    fromAbove: fromAbove, below: below)
                ForEach(pieces) { piece in
                    LinearGradient(
                        colors: [
                            palette.borderStrong.opacity(piece.inkFrom), palette.borderStrong.opacity(piece.inkTo),
                        ],
                        startPoint: .top, endPoint: .bottom
                    )
                    .frame(width: 1, height: piece.to - piece.from)
                    .offset(x: TraceColumns.spine(scale: scale), y: piece.from)
                }
            }
            .accessibilityHidden(true)
        }
    }
}

/// An unbroken length of the rail and how strong it is at each end.
private struct RailPiece: Identifiable {
    /// The rail fades over its last 44, and runs 6 past the last line.
    private static let fade: CGFloat = 44
    private static let tail: CGFloat = 6

    let from: CGFloat
    let to: CGFloat
    let inkFrom: CGFloat
    let inkTo: CGFloat
    var id: CGFloat { from }

    static func of(
        _ stops: [(mark: TraceMark, middle: CGFloat, row: CGRect)], height: CGFloat, fromAbove: Bool, below: Bool
    ) -> [RailPiece] {
        let stops = stops.sorted { $0.row.minY < $1.row.minY }
        guard let first = stops.first, let last = stops.last else { return [] }
        // Nothing hangs off a last node, so the rail stops at it.
        let foot = below ? height : last.mark == .node ? last.row.minY : height + tail
        let solid = below ? foot : foot - fade
        var pieces: [RailPiece] = []
        func ink(_ at: CGFloat) -> CGFloat { at <= solid ? 1 : max(0, (foot - at) / fade) }
        func add(_ from: CGFloat, _ to: CGFloat) {
            for (from, to) in [(from, min(to, solid)), (max(from, solid), min(to, foot))] where to > from {
                pieces.append(RailPiece(from: from, to: to, inkFrom: ink(from), inkTo: ink(to)))
            }
        }
        var from = fromAbove ? 0 : first.row.minY + first.middle - 0.5
        for stop in stops {
            switch stop.mark {
            case .tick: continue
            case .dot:
                let dot = stop.row.minY + stop.middle
                add(from, dot - RailStop.dotGap)
                from = dot + RailStop.dotGap
            case .node:
                add(from, stop.row.minY)
                from = stop.row.maxY
            }
        }
        add(from, foot)
        return pieces
    }
}
