import SwiftUI

/// Option A live thinking mark: 3x3 animated accent squares with no frame around them.
/// Drops to static cells under Reduce Motion and unmounts to 0 Hz when the turn settles.
struct LivingMatrix: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    @Environment(\.scenePhase) private var phase
    private static let periods: [Double] = [1.2, 1.58, 0.9, 1.4, 1.05, 1.3, 0.95, 1.5, 1.15]

    var body: some View {
        let paused = still || phase != .active
        TimelineView(.animation(minimumInterval: 1 / 30, paused: paused)) { timeline in
            let time = timeline.date.timeIntervalSinceReferenceDate
            Canvas { context, _ in
                for (index, period) in Self.periods.enumerated() {
                    let rect = CGRect(
                        x: Double(index % 3) * 4.2,
                        y: Double(index / 3) * 4.2,
                        width: 2.6,
                        height: 2.6
                    )
                    context.opacity =
                        paused
                        ? 0.65
                        : Self.opacity(time, period: period, delay: Double(index * 230 % Int(period * 1000)) / 1000)
                    context.fill(Path(roundedRect: rect, cornerRadius: 0.7), with: .color(palette.accent))
                }
            }
        }
        .frame(width: 11, height: 11)
        .accessibilityHidden(true)
    }

    private static func opacity(_ time: Double, period: Double, delay: Double) -> Double {
        let phase = (time - delay).truncatingRemainder(dividingBy: period) / period
        let rise = phase < 0.5 ? phase * 2 : (1 - phase) * 2
        let eased = rise < 0.5 ? 2 * rise * rise : 1 - pow(-2 * rise + 2, 2) / 2
        return 0.18 + 0.82 * eased
    }
}

/// The one line work folds behind, the same shape while it runs and once it settled: a mark, what it says, a chevron
/// right after the words, and a hairline as wide as the column. The turn's end changes the words and nothing moves.
private struct FoldLine<Mark: View, Words: View>: View {
    @Environment(\.palette) private var palette
    let open: Bool
    let label: String
    /// Nil where the line has nothing to open.
    let onToggle: (() -> Void)?
    @ViewBuilder let mark: Mark
    @ViewBuilder let words: Words

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let onToggle {
                Button {
                    Haptics.select()
                    onToggle()
                } label: {
                    line
                }
                .buttonStyle(ActiveFill(radius: 8))
                .padding(.horizontal, -6)
                .accessibilityLabel(label)
                .accessibilityValue(open ? "expanded" : "collapsed")
            } else {
                line.padding(.horizontal, -6)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(label)
            }
            Rectangle().fill(palette.ink.opacity(0.14)).frame(height: 1).padding(.bottom, open ? 0 : 8)
        }
    }

    private var line: some View {
        HStack(spacing: TraceColumns.gap) {
            mark.frame(width: TraceColumns.slot, height: TraceColumns.slot)
            words
            if onToggle != nil {
                IconView(icon: Icons.chevron, size: 10).opacity(0.7).rotationEffect(.degrees(open ? 90 : 0))
            }
        }
        .font(Theme.ui(12.5, .medium))
        .foregroundStyle(palette.ink.mixed(with: palette.inkDim, 0.6))
        .lineLimit(1)
        .frame(maxWidth: .infinity, minHeight: 24, alignment: .leading)
        .padding(.top, 13)
        .padding(.bottom, 7)
        .padding(.horizontal, 6)
        .contentShape(Rectangle())
    }
}

/// What a running turn's line says.
struct LiveLine: Equatable {
    /// Nil while nothing names it, as when the agent writes its reply.
    var doing: Doing?
    /// When the turn began.
    var since: Date
    /// The newest sentence it thought, until its reply begins.
    var peek: String?
}

extension LiveLine {
    /// What a running turn's line says, or nil while no turn runs or its own named step is said instead.
    @MainActor
    static func of(_ rows: ChatRows, detail: ChatDetail, stopping: Bool = false, asked: Bool = false, since: Date)
        -> LiveLine?
    {
        guard rows.running || stopping else { return nil }
        let quiet = detail.normalized == .quiet
        if stopping { return LiveLine(doing: Doing(String(localized: "Stopping")), since: since) }
        if !quiet, rows.head.turn?.on != nil { return nil }
        return LiveLine(
            doing: asked ? nil : ChatWords.doing(rows.head.activity), since: since,
            peek: quiet ? ChatDetailFolding.liveThoughtPeek(rows.messages, running: rows.running) : nil)
    }
}

/// A running turn's line: the moving mark, what the agent is doing and how long the turn has run.
struct LiveTurnLine: View {
    @Environment(\.palette) private var palette
    let live: LiveLine
    var open = false
    var onToggle: (() -> Void)?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            FoldLine(
                open: open, label: live.doing.map { [$0.verb, $0.what ?? ""].joined(separator: " ") } ?? "Working",
                onToggle: onToggle
            ) {
                LivingMatrix()
            } words: {
                TimelineView(.periodic(from: live.since, by: 1)) { timeline in
                    words(seconds: Int(timeline.date.timeIntervalSince(live.since)))
                }
            }
            if !open, let peek = live.peek {
                ThoughtPeek(peek: peek)
                    .padding(.leading, TraceColumns.inset)
                    .padding(.bottom, 8)
            }
        }
    }

    private func words(seconds: Int) -> some View {
        let quiet = palette.ink.mixed(with: palette.inkDim, 0.6)
        let spent = seconds > 0 ? ChatWords.elapsed(seconds: seconds) : nil
        return HStack(spacing: 4) {
            if let doing = live.doing {
                Shimmer(text: doing.verb, font: Theme.ui(12.5, .medium), color: quiet).fixedSize()
                if let what = doing.what {
                    Text(what).font(doing.typed ? Theme.mono(11.5) : Theme.ui(12.5, .medium)).layoutPriority(-1)
                }
                if let spent { Text(verbatim: "· \(spent)").monospacedDigit().fixedSize() }
            } else {
                Shimmer(
                    text: spent.map { String(localized: "Working for \($0)") } ?? String(localized: "Working"),
                    font: Theme.ui(12.5, .medium).monospacedDigit(), color: quiet)
            }
        }
    }
}

/// The latest thought in one line. The next sentence rises in over the last, which stays long enough to read.
private struct ThoughtPeek: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    private static let read = 0.9
    let peek: String
    @State private var shown: String?
    @State private var step = 0
    @State private var since = Date.now

    var body: some View {
        ZStack(alignment: .leading) {
            Text(shown ?? peek)
                .font(Theme.ui(12))
                .foregroundStyle(palette.tertiary)
                .lineLimit(1)
                .id(step)
                .transition(
                    .asymmetric(
                        insertion: .offset(y: 10).combined(with: .opacity),
                        removal: .offset(y: -10).combined(with: .opacity)))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipped()
        .task(id: peek) { await advance() }
    }

    private func advance() async {
        guard let shown, !ChatDetailFolding.sameSentence(shown, peek) else {
            self.shown = peek
            return
        }
        try? await Task.sleep(for: .seconds(max(0, Self.read + since.timeIntervalSinceNow)))
        guard !Task.isCancelled else { return }
        since = .now
        withAnimation(still ? nil : .easeOut(duration: 0.22)) {
            self.shown = peek
            step += 1
        }
    }
}

/// A finished turn's work, or a quiet stretch's, folded to one line above what it left in view in `Quiet`: the agent's
/// mark, how long it took and what it did. A tap opens it where it is.
struct WorkSummary: View {
    @Environment(TranscriptContext.self) private var context
    let fold: WorkFold
    let open: Bool
    let onToggle: () -> Void

    var body: some View {
        FoldLine(open: open, label: said(tight: 0).joined(separator: ", "), onToggle: onToggle) {
            OwnMark(
                agentId: context.agentId, provider: context.provider, chief: context.chief, size: TraceColumns.slot)
        } words: {
            // A phone too narrow for the whole line says less of it, a step at a time, and never cuts a word.
            ViewThatFits(in: .horizontal) {
                ForEach(0..<6) { tight in Text(verbatim: said(tight: tight).joined(separator: " · ")) }
            }
        }
    }

    /// What the line says. Each step of `tight` says less: no `N more`, one kind of work, `wakes` alone, no messages,
    /// then only how long it took.
    private func said(tight: Int) -> [String] {
        let stretch = fold.stretch
        let wakes = stretch?.wakes?.count ?? 0
        let messages = stretch?.messages ?? 0
        return [
            ChatWords.settled(
                stretch.map(\.took) ?? fold.took, thought: stretch == nil && fold.thought, stopped: fold.stopped == true
            ),
            wakes > 0 ? ChatWords.wakes(wakes, short: tight > 2) : nil,
            tight < 5
                ? ChatWords.did(
                    stretch.map { $0.did ?? [] } ?? fold.did ?? [], calls: stretch?.calls ?? fold.calls,
                    phrases: tight < 2 ? 2 : 1, rest: tight < 1)
                : nil,
            messages > 0 && tight < 4 ? ChatWords.messages(messages) : nil,
        ]
        .compactMap { $0 }
    }
}
