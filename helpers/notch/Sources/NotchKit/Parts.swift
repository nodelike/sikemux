import AppKit
import Observation
import SwiftUI

/// One shared timer for all relative timestamps and wait rings while the open island is on screen.
@Observable
final class LiveClock {
    private(set) var fast = Date()
    private(set) var slow = Date()
    private(set) var halfMinute = Date()

    @ObservationIgnored private var timer: Timer?
    @ObservationIgnored private var ticks = 0

    deinit { stop() }

    func start() {
        stop()
        let now = Date()
        fast = now
        slow = now
        halfMinute = now
        ticks = 0
        let timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            guard let self else { return }
            self.ticks += 1
            let now = Date()
            self.fast = now
            if self.ticks % 15 == 0 { self.slow = now }
            if self.ticks % 30 == 0 { self.halfMinute = now }
        }
        timer.tolerance = 0.2
        self.timer = timer
    }

    func stop() {
        timer?.invalidate()
        timer = nil
    }
}

extension EnvironmentValues {
    @Entry var liveClock: LiveClock? = nil
}

/// The rail's state marks: a twinkling grid while working, an amber dot that
/// rings twice when it starts needing you, a purple dot when done, a red one when it failed.
struct StateMark: View {
    let mark: Mark
    /// How far a wait has run, for its ring, once its length is known.
    var through: Double? = nil
    @Environment(\.stillMarks) private var still

    var body: some View {
        switch mark {
        case .working where still: StillTwinkle(colour: Theme.live)
        case .working: TwinkleGrid(colour: Theme.live).frame(width: 16, height: 16)
        case .needs: PingDot(colour: Theme.warn)
        case .done: Dot(colour: Theme.accent)
        case .failed: Dot(colour: Theme.danger)
        case .waiting: WaitRing(through: through)
        case .timer:
            IconView(icon: Icons.timer, size: 11).foregroundStyle(Theme.command).frame(width: 16, height: 16)
        case .stopped:
            Circle().strokeBorder(Theme.inkDim, lineWidth: 1.5).frame(width: 7, height: 7).frame(width: 16, height: 16)
        case .idle: EmptyView()
        }
    }
}

/// A wait's ring: the track, and the share of the wait gone filled clockwise from the top.
private struct WaitRing: View {
    let through: Double?

    var body: some View {
        ZStack {
            Circle().stroke(Theme.hairline, lineWidth: 1.6)
            if let through, through > 0.005 {
                Circle()
                    .trim(from: 0, to: min(through, 0.999))
                    .stroke(Theme.inkDim, style: StrokeStyle(lineWidth: 1.6, lineCap: .round))
                    .rotationEffect(.degrees(-90))
            }
        }
        .frame(width: 9.4, height: 9.4)
        .frame(width: 16, height: 16)
    }
}

/// An agent row's mark for how its turn stands, with the time beside it while one runs: the
/// minutes a wait has left, or how long it has waited on the person, as the app's rail draws it.
struct TurnMark: View {
    let mark: Mark
    let turn: TurnState?
    @Environment(\.liveClock) private var clock

    private var hasWaitRing: Bool {
        guard let turn, turn.state == .waiting, let wait = turn.wait else { return false }
        return Mark.fills(wait) && (wait.expectedMs ?? 0) > 0
    }

    private var hasMinuteLabel: Bool {
        guard let turn else { return false }
        switch turn.state {
        case .waiting: return turn.wait?.until != nil
        case .needsYou: return turn.call != nil
        default: return false
        }
    }

    var body: some View {
        Group {
            if hasWaitRing {
                if let clock {
                    content(at: clock.fast)
                } else {
                    TimelineView(.periodic(from: .now, by: 1)) { context in
                        content(at: context.date)
                    }
                }
            } else if hasMinuteLabel {
                if let clock {
                    content(at: clock.slow)
                } else {
                    TimelineView(.periodic(from: .now, by: 15)) { context in
                        content(at: context.date)
                    }
                }
            } else {
                StateMark(mark: mark)
            }
        }
        .fixedSize()
    }

    @ViewBuilder
    private func content(at date: Date) -> some View {
        let now = date.timeIntervalSince1970 * 1000
        HStack(spacing: 2) {
            if let turn, let time = Self.short(turn, now: now) {
                Text(time)
                    .font(Theme.ui(11, .medium))
                    .monospacedDigit()
                    .foregroundStyle(mark == .needs ? Theme.warn : mark == .timer ? Theme.command : Theme.inkFaint)
            }
            StateMark(mark: mark, through: turn.flatMap { Self.through($0, now: now) })
        }
    }

    /// How far a known wait has run.
    static func through(_ turn: TurnState, now: Double) -> Double? {
        guard turn.state == .waiting, let wait = turn.wait, Mark.fills(wait), let expected = wait.expectedMs else { return nil }
        return min(1, (now - Double(wait.startedAt)) / Double(expected))
    }

    /// The minutes a known wait has left ("4m"), how long a call has waited ("12m", "3h", "5d"), or when a timer goes off.
    static func short(_ turn: TurnState, now: Double) -> String? {
        switch turn.state {
        case .waiting:
            guard let wait = turn.wait else { return nil }
            if Mark.fills(wait), let expected = wait.expectedMs {
                let left = max(0, Double(wait.startedAt + expected) - now)
                return "\(max(1, Int((left / 60_000).rounded(.up))))m"
            }
            return wait.until.map { TriggerTime.format(Date(timeIntervalSince1970: Double($0) / 1000), Date(timeIntervalSince1970: now / 1000)) }
        case .needsYou:
            guard let call = turn.call else { return nil }
            return CallCard.age(call.waitingSince, now: Date(timeIntervalSince1970: now / 1000))
        default:
            return nil
        }
    }
}

/// The glyph beside a running total on the closed island, in the slot a state mark takes.
struct RunningGlyph: View {
    let icon: IconDef
    let size: CGFloat
    let colour: Color

    var body: some View {
        IconView(icon: icon, size: size)
            .foregroundStyle(colour)
            .frame(width: 16, height: 16)
    }
}

struct SubagentCount: View {
    let count: Int

    var body: some View {
        HStack(spacing: 3) {
            IconView(icon: Icons.agent, size: 10).foregroundStyle(Theme.live)
            Text(verbatim: "\(count)").font(Theme.ui(11, .medium)).monospacedDigit().foregroundStyle(Theme.ink)
        }
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(count) \(count == 1 ? "subagent" : "subagents") running")
    }
}

struct ShellCount: View {
    let count: Int

    var body: some View {
        HStack(spacing: 3) {
            IconView(icon: Icons.command, size: 11).foregroundStyle(Theme.warn)
            Text(verbatim: "\(count)").font(Theme.ui(11, .medium)).monospacedDigit().foregroundStyle(Theme.ink)
        }
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(count) \(count == 1 ? "shell or monitor" : "shells or monitors") running")
    }
}

private struct Dot: View {
    let colour: Color

    var body: some View {
        Circle().fill(colour).frame(width: 7, height: 7).frame(width: 16, height: 16)
    }
}

private struct PingDot: View {
    let colour: Color
    @State private var rang = false

    var body: some View {
        ZStack {
            ForEach(0..<2, id: \.self) { ring in
                Circle()
                    .stroke(colour, lineWidth: 1.5)
                    .frame(width: 7, height: 7)
                    .scaleEffect(rang ? 2.4 : 0.6)
                    .opacity(rang ? 0 : 0.9)
                    .animation(.timingCurve(0.2, 0.6, 0.3, 1, duration: 0.52).delay(Double(ring) * 0.38), value: rang)
            }
            Circle().fill(colour).frame(width: 7, height: 7)
        }
        .frame(width: 16, height: 16)
        .onAppear { rang = true }
    }
}

private struct TwinkleGrid: NSViewRepresentable {
    let colour: Color

    func makeNSView(context: Context) -> TwinkleGridView { TwinkleGridView() }

    func updateNSView(_ view: TwinkleGridView, context: Context) {
        view.colour = NSColor(colour).cgColor
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: TwinkleGridView, context: Context) -> CGSize? {
        CGSize(width: TwinkleGridView.side, height: TwinkleGridView.side)
    }
}

/// Core Animation runs the twinkle so SwiftUI does no work per frame.
final class TwinkleGridView: NSView {
    static let side: CGFloat = 16
    static let cellSide: CGFloat = 3.5
    private static let spacing: CGFloat = 1.5
    private static let cells: [(period: Double, offset: Double)] = [
        (0.9, 0), (1.24, -0.52), (1.58, -1.04), (1.07, -0.39), (1.41, -0.91),
        (0.9, -0.26), (1.24, -0.78), (1.58, -0.13), (1.07, -0.65),
    ]
    private static let samples = 100
    private static let keyTimes = (0...samples).map { NSNumber(value: Double($0) / Double(samples)) }
    private static let values = (0...samples).map { opacity(at: Double($0) / Double(samples)) }

    private let cellLayers: [CALayer] = cells.map { _ in CALayer() }
    private var twinkling = false
    private var occlusionObserver: NSObjectProtocol?

    var colour: CGColor = NSColor.white.cgColor {
        didSet { cellLayers.forEach { $0.backgroundColor = colour } }
    }

    init() {
        super.init(frame: CGRect(x: 0, y: 0, width: Self.side, height: Self.side))
        wantsLayer = true
        for (index, cell) in cellLayers.enumerated() {
            cell.backgroundColor = colour
            cell.opacity = Float(Self.stillOpacity(index))
            layer?.addSublayer(cell)
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    deinit {
        if let observer = occlusionObserver {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    override var intrinsicContentSize: NSSize { NSSize(width: Self.side, height: Self.side) }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func layout() {
        super.layout()
        let grid = Self.cellSide * 3 + Self.spacing * 2
        let inset = (Self.side - grid) / 2
        // Whole pixels at 1x would swell cells to 4px, 1px apart, and square off corners this small,
        // so there only the grid's own corner is snapped and the cells keep their half points.
        let sharp = (window?.backingScaleFactor ?? 2) >= 2
        let origin = backingAlignedRect(bounds, options: .alignAllEdgesNearest).origin
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for (index, cell) in cellLayers.enumerated() {
            let top = inset + CGFloat(index / 3) * (Self.cellSide + Self.spacing)
            let rect = CGRect(
                x: inset + CGFloat(index % 3) * (Self.cellSide + Self.spacing),
                y: isFlipped ? top : bounds.height - top - Self.cellSide,
                width: Self.cellSide,
                height: Self.cellSide
            )
            cell.cornerRadius = sharp ? 0.75 : 1.5
            cell.frame = sharp
                ? backingAlignedRect(rect, options: .alignAllEdgesNearest)
                : rect.offsetBy(dx: origin.x, dy: origin.y)
        }
        CATransaction.commit()
    }

    override func viewDidHide() {
        super.viewDidHide()
        updateTwinkling()
    }

    override func viewDidUnhide() {
        super.viewDidUnhide()
        updateTwinkling()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let observer = occlusionObserver {
            NotificationCenter.default.removeObserver(observer)
            occlusionObserver = nil
        }
        if let window {
            occlusionObserver = NotificationCenter.default.addObserver(
                forName: NSWindow.didChangeOcclusionStateNotification,
                object: window,
                queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated {
                    self?.updateTwinkling()
                }
            }
        }
        updateTwinkling()
    }

    private var shouldTwinkle: Bool {
        guard let window, !isHiddenOrHasHiddenAncestor else { return false }
        return window.occlusionState.contains(.visible)
    }

    private func updateTwinkling() {
        if shouldTwinkle {
            guard !twinkling else { return }
            twinkling = true
            startTwinkling()
        } else {
            guard twinkling else { return }
            twinkling = false
            stopTwinkling()
        }
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        let scale = window?.backingScaleFactor ?? 2
        cellLayers.forEach { $0.contentsScale = scale }
        needsLayout = true
    }

    private func startTwinkling() {
        let now = Date().timeIntervalSinceReferenceDate
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for (layer, cell) in zip(cellLayers, Self.cells) {
            let phase = Self.phase(now, cell)
            layer.opacity = Float(Self.opacity(at: phase))
            let twinkle = CAKeyframeAnimation(keyPath: "opacity")
            twinkle.values = Self.values
            twinkle.keyTimes = Self.keyTimes
            twinkle.calculationMode = .linear
            twinkle.duration = cell.period
            twinkle.repeatCount = .infinity
            twinkle.timeOffset = phase * cell.period
            twinkle.isRemovedOnCompletion = false
            layer.add(twinkle, forKey: "twinkle")
        }
        CATransaction.commit()
    }

    private func stopTwinkling() {
        cellLayers.forEach { $0.removeAnimation(forKey: "twinkle") }
    }

    static func stillOpacity(_ index: Int) -> Double {
        opacity(at: phase(0, cells[index]))
    }

    private static func phase(_ time: Double, _ cell: (period: Double, offset: Double)) -> Double {
        let phase = ((time + cell.offset) / cell.period).truncatingRemainder(dividingBy: 1)
        return phase < 0 ? phase + 1 : phase
    }

    /// The app's keyframes: dim, brightest two fifths of the way through, dim again.
    private static func opacity(at phase: Double) -> Double {
        let rise = phase < 0.4 ? phase / 0.4 : 1 - (phase - 0.4) / 0.6
        let eased = rise * rise * (3 - 2 * rise)
        return 0.2 + 0.8 * eased
    }
}

/// The twinkling grid at one moment, drawn by SwiftUI alone.
private struct StillTwinkle: View {
    let colour: Color

    var body: some View {
        Grid(horizontalSpacing: 1.5, verticalSpacing: 1.5) {
            ForEach(0..<3, id: \.self) { row in
                GridRow {
                    ForEach(0..<3, id: \.self) { column in
                        RoundedRectangle(cornerRadius: 0.75)
                            .fill(colour)
                            .frame(width: TwinkleGridView.cellSide, height: TwinkleGridView.cellSide)
                            .opacity(TwinkleGridView.stillOpacity(row * 3 + column))
                    }
                }
            }
        }
        .frame(width: 16, height: 16)
    }
}

struct CapsuleButton: View {
    let title: String
    var primary = false
    var height: CGFloat = 32
    let action: () -> Void

    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(Theme.ui(12.5, .semibold))
                .lineLimit(1)
                .foregroundStyle(primary ? Theme.onAccent : Theme.ink)
                .frame(maxWidth: .infinity)
                .frame(height: height)
                .background(Capsule().fill(fill))
                .contentShape(Capsule())
        }
        .plainButton()
        .onHover { hovering = $0 }
    }

    private var fill: Color {
        if primary { return hovering ? Color(hex: "#b08fff") : Theme.accent }
        return Color.white.opacity(hovering ? 0.16 : 0.1)
    }
}

struct HoverCapsule<Label: View>: View {
    var selected = false
    var selectedFill = Color.white.opacity(0.12)
    let action: () -> Void
    @ViewBuilder let label: () -> Label

    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            label().background(Capsule().fill(selected ? selectedFill : hovering ? Theme.hover : .clear)).contentShape(Capsule())
        }
        .plainButton()
        .onHover { hovering = $0 }
    }
}

/// How long an item has stood: a clock while it works or waits, how long ago once it finished.
/// How long until a trigger wakes the agent, in the rail's tight column, rounded up: `now`, `1m`, `3h`, `4d`.
struct TriggerTime: View {
    let at: Date
    @Environment(\.liveClock) private var clock

    var body: some View {
        Group {
            if let clock {
                row(at: clock.halfMinute)
            } else {
                TimelineView(.periodic(from: .now, by: 30)) { context in
                    row(at: context.date)
                }
            }
        }
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("A trigger wakes it in \(Self.format(at, .now))")
    }

    private func row(at date: Date) -> some View {
        HStack(spacing: 3) {
            IconView(icon: Icons.timer, size: 11).foregroundStyle(Theme.command)
            Text(Self.format(at, date)).font(Theme.ui(11, .medium)).monospacedDigit().foregroundStyle(Theme.ink)
        }
    }

    static func format(_ at: Date, _ now: Date) -> String {
        let seconds = max(0, Int(at.timeIntervalSince(now)))
        if seconds == 0 { return "now" }
        if seconds < 3600 { return "\((seconds + 59) / 60)m" }
        if seconds < 86_400 { return "\(seconds / 3600)h" }
        return "\(seconds / 86_400)d"
    }
}

struct SinceText: View {
    let mark: Mark
    let since: Date?
    @Environment(\.liveClock) private var clock

    private var isSlow: Bool { mark == .done || mark == .failed }

    private var interval: TimeInterval { isSlow ? 15 : 1 }

    var body: some View {
        if since != nil {
            if let clock {
                label(at: isSlow ? clock.slow : clock.fast)
            } else {
                TimelineView(.periodic(from: .now, by: interval)) { context in
                    label(at: context.date)
                }
            }
        }
    }

    private func label(at date: Date) -> some View {
        Text(Self.format(mark, since, date))
            .font(Theme.ui(11.5))
            .monospacedDigit()
            .foregroundStyle(Theme.inkFaint)
    }

    static func format(_ mark: Mark, _ since: Date?, _ now: Date) -> String {
        guard let since else { return "" }
        let seconds = max(0, Int(now.timeIntervalSince(since)))
        if mark == .done || mark == .failed {
            if seconds < 60 { return "just now" }
            if seconds < 3600 { return "\(seconds / 60)m ago" }
            return "\(seconds / 3600)h ago"
        }
        let hours = seconds / 3600
        let minutes = seconds % 3600 / 60
        let rest = seconds % 60
        return hours > 0 ? String(format: "%d:%02d:%02d", hours, minutes, rest) : String(format: "%d:%02d", minutes, rest)
    }
}
