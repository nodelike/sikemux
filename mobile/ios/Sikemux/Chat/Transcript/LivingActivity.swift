import SwiftUI

/// Option A live thinking mark: 3x3 animated accent squares inside a 22x22 rounded-6 halo.
/// Drops to static cells under Reduce Motion and unmounts to 0 Hz when the turn settles.
struct LivingMatrix: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    @Environment(\.scenePhase) private var phase
    private static let periods: [Double] = [1.2, 1.58, 0.9, 1.4, 1.05, 1.3, 0.95, 1.5, 1.15]

    var body: some View {
        let paused = still || phase != .active
        let shape = RoundedRectangle(cornerRadius: 6, style: .continuous)
        ZStack {
            shape.fill(palette.accent.opacity(0.11))
            shape.strokeBorder(palette.accent.opacity(0.24), lineWidth: 1)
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
        }
        .frame(width: 22, height: 22)
        .accessibilityHidden(true)
    }

    private static func opacity(_ time: Double, period: Double, delay: Double) -> Double {
        let phase = (time - delay).truncatingRemainder(dividingBy: period) / period
        let rise = phase < 0.5 ? phase * 2 : (1 - phase) * 2
        let eased = rise < 0.5 ? 2 * rise * rise : 1 - pow(-2 * rise + 2, 2) / 2
        return 0.18 + 0.82 * eased
    }
}

/// Live activity bar under the last transcript row (Option A: Living Matrix + Shimmer + fading thought peek).
struct LivingActivityLine: View {
    @Environment(\.palette) private var palette
    let doing: Doing
    let since: Date
    var expandable = false
    var open = false
    var thoughtPeek: String?
    var onToggle: (() -> Void)?

    var body: some View {
        let content = VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 9) {
                LivingMatrix()
                Shimmer(text: doing.verb, font: Theme.ui(13, .medium), color: palette.ink).fixedSize()
                if let what = doing.what {
                    Text(what)
                        .font(doing.typed ? Theme.mono(12) : Theme.ui(12.5))
                        .foregroundStyle(palette.secondary)
                        .lineLimit(1)
                        .layoutPriority(-1)
                }
                TimelineView(.periodic(from: since, by: 1)) { timeline in
                    let seconds = Int(timeline.date.timeIntervalSince(since).rounded())
                    if seconds > 0 {
                        Text("· \(ChatWords.duration(ms: Double(seconds) * 1000))")
                            .font(Theme.mono(11))
                            .monospacedDigit()
                            .foregroundStyle(palette.inkFaint)
                            .fixedSize()
                    }
                }
                if expandable {
                    Spacer(minLength: 4)
                    IconView(icon: Icons.chevron, size: 10)
                        .foregroundStyle(palette.tertiary)
                        .rotationEffect(.degrees(open ? 90 : 0))
                }
            }
            if !open, let peek = thoughtPeek, !peek.isEmpty {
                Text(peek)
                    .font(Theme.ui(12))
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .padding(.leading, 31)
                    .transition(.opacity)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, 6)
        .padding(.horizontal, expandable ? 6 : 0)
        .contentShape(Rectangle())

        Group {
            if expandable, let onToggle {
                Button {
                    Haptics.select()
                    onToggle()
                } label: {
                    content
                }
                .buttonStyle(ActiveFill(radius: 8))
                .padding(.horizontal, -6)
                .accessibilityValue(open ? "expanded" : "collapsed")
            } else {
                content
            }
        }
        .padding(.top, 10)
        .padding(.bottom, 4)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(doing.what.map { "\(doing.verb) \($0)" } ?? doing.verb)
    }
}

/// A finished answer's work, folded above the reply it closed with in `Quiet` mode, as on the Mac.
struct WorkSummary: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var context
    let took: Int?
    let calls: Int
    let thought: Bool
    var extraMessages = 0
    let open: Bool
    let onToggle: () -> Void

    var body: some View {
        let ink = palette.ink.mixed(with: palette.inkDim, 0.6)
        let worked = ChatWords.worked(took, thought: thought && extraMessages == 0)
        let extras = extraMessages > 0 ? ChatDetailFolding.extraMessagesLabel(extraMessages) : nil
        VStack(alignment: .leading, spacing: 0) {
            Button {
                Haptics.select()
                onToggle()
            } label: {
                HStack(spacing: 8) {
                    OwnMark(agentId: context.agentId, provider: context.provider, chief: context.chief, size: 17)
                    Text(worked)
                    if calls > 0 {
                        Text("·").padding(.horizontal, -2)
                        Text(ChatWords.calls(calls))
                    }
                    if let extras {
                        Text("·").padding(.horizontal, -2)
                        Text(extras)
                    }
                    IconView(icon: Icons.chevron, size: 10).opacity(0.7).rotationEffect(.degrees(open ? 90 : 0))
                }
                .font(Theme.ui(12.5))
                .foregroundStyle(ink)
                .frame(height: 24)
                .padding(.horizontal, 6)
                .contentShape(Rectangle())
            }
            .buttonStyle(ActiveFill(radius: 6))
            .padding(.leading, -6)
            .accessibilityLabel(
                [worked, calls > 0 ? ChatWords.calls(calls) : nil, extras].compactMap { $0 }.joined(separator: ", ")
            )
            .accessibilityValue(open ? "expanded" : "collapsed")
            Rectangle().fill(palette.ink.opacity(0.14)).frame(height: 1).padding(.top, 4)
        }
        .padding(.top, 8)
        .padding(.bottom, 4)
    }
}
