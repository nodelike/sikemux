import SwiftUI

private enum Bar {
    static let wide: CGFloat = 2.5
    static let gap: CGFloat = 2
    static let step = wide + gap

    static func draw(_ tall: CGFloat, at x: CGFloat, in context: GraphicsContext, size: CGSize, ink: Color) {
        let height = max(wide, size.height * tall)
        let shape = CGRect(x: x, y: (size.height - height) / 2, width: wide, height: height)
        context.fill(Path(roundedRect: shape, cornerRadius: wide / 2), with: .color(ink))
    }

    /// A number from 0 to 1 that is always the same for one bar.
    static func roll(_ seed: Int) -> Double {
        let wave = sin(Double(seed) * 12.9898) * 43_758.547
        return wave - wave.rounded(.down)
    }
}

/// The strip under dictated words, as wide as its room: a bar for each 55 ms, the newest on the right.
struct SpeechStrip: View {
    @Environment(\.palette) private var palette
    let level: Float
    let listening: Bool

    @State private var heard = HeardLevels()

    var body: some View {
        TimelineView(.periodic(from: heard.started, by: HeardLevels.every)) { timeline in
            Canvas { context, size in
                if listening { heard.fill(to: timeline.date, with: level) }
                var bar = heard.added - 1
                var x = size.width - Bar.wide
                while x >= 0 {
                    let tall = min(1, max(0.1, CGFloat(heard.at(bar))))
                    let rise = min(1, max(0, (tall - 0.1) / 0.45))
                    let strength = 0.5 + 0.5 * rise * rise * (3 - 2 * rise)
                    Bar.draw(tall, at: x, in: context, size: size, ink: palette.secondary.opacity(strength))
                    x -= Bar.step
                    bar -= 1
                }
            }
        }
        .frame(height: 24)
        .accessibilityHidden(true)
    }
}

/// The last few seconds of loudness. The microphone reports slower than bars pass, so each bar takes its own share of
/// the last report rather than several standing equally tall.
@MainActor
private final class HeardLevels {
    static let every: TimeInterval = 0.055
    private static let kept = 256

    let started = Date()
    private(set) var added = 0
    private var levels = [Float](repeating: 0, count: kept)
    private var filled: Date
    private var holds = false

    init() {
        filled = started
        #if DEBUG
            if Showcase.current != nil {
                ShowcaseSpeech.levels.forEach(add)
                holds = true
            }
        #endif
    }

    func fill(to now: Date, with level: Float) {
        guard !holds else { return }
        let due = Int(now.timeIntervalSince(filled) / Self.every)
        guard due > 0 else { return }
        for _ in 0..<min(due, Self.kept) { add(level) }
        filled = filled.addingTimeInterval(Double(due) * Self.every)
    }

    func at(_ bar: Int) -> Float { bar < 0 || bar <= added - Self.kept ? 0 : levels[bar % Self.kept] }

    private func add(_ level: Float) {
        levels[added % Self.kept] = level * Float(0.4 + 0.6 * Bar.roll(added))
        added += 1
    }
}

#if DEBUG
    /// How loud a recorded sentence is, one level for each 200 ms the microphone reports, held as bars pass.
    private enum ShowcaseSpeech {
        private static let sentence: [Float] = [
            0.02, 0.74, 0.11, 0.84, 0.55, 0.67, 0.27, 0.02, 0.02, 0.52, 0.64, 0.65, 0.57, 0.35, 0.61, 0.39,
        ]
        static let levels = (0..<64).map { sentence[($0 * 55 / 200) % sentence.count] }
    }
#endif

/// The mark of a live call: five upright bars, still on a button and swinging while someone talks.
struct VoiceGlyph: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let ink: Color
    var height: CGFloat = 16
    var swinging = false

    private static let bars = 5

    var body: some View {
        let moves = swinging && !reduceMotion
        TimelineView(.animation(minimumInterval: 1 / 30, paused: !moves)) { timeline in
            let seconds = timeline.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 3_600)
            Canvas { context, size in
                for bar in 0..<Self.bars {
                    let tall =
                        moves
                        ? 0.65 + 0.35 * sin(seconds * (5.6 + 1.9 * Bar.roll(bar + 3)) + Double(bar) * 1.7)
                        : 0.45 + 0.55 * sin(.pi * (Double(bar) + 0.5) / Double(Self.bars))
                    Bar.draw(tall, at: CGFloat(bar) * Bar.step, in: context, size: size, ink: ink)
                }
            }
        }
        .frame(width: CGFloat(Self.bars) * Bar.step - Bar.gap, height: height)
        .accessibilityHidden(true)
    }
}
