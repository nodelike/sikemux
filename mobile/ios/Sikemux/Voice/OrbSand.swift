import Foundation

/// The orb's grains. Each slides towards where a plate sounding the state's figure lies still, and the voice shakes
/// them loose. Everything is worked out in place, so a frame makes no garbage.
@MainActor
final class OrbSand {
    static let inkCount = 4
    /// How long muted sand takes to come to rest.
    static let restsAfter: TimeInterval = 2.5
    private static let grains = 1_700
    private static let edge: Float = 0.95
    private static let thinkingFigures = [23, 34, 25, 45]
    private static let speakingFigures = [47, 56, 37]

    private(set) var phase: VoiceCallPhase
    private(set) var since: Float = 0
    private(set) var level: Float = 0
    private(set) var turn: Float = 0
    /// How much of the glow behind the grains shows: none of it once muted.
    private(set) var lit: Float = 1
    private(set) var inks: [SIMD3<Float>] = []

    private var u = [Float](repeating: 0, count: grains)
    private var v = [Float](repeating: 0, count: grains)
    private var energy: Float = 0.2
    private var n: Float = 3
    private var m: Float = 5
    private var seed: UInt32 = 7
    private var last: Date?

    init(phase: VoiceCallPhase) {
        self.phase = phase
        for grain in 0..<Self.grains { spawn(grain) }
    }

    /// Brings the sand to `now`.
    func run(to now: Date, phase: VoiceCallPhase, heard: Float, inks wanted: [SIMD3<Float>]) {
        enter(phase)
        guard let last else {
            self.last = now
            inks = wanted
            for _ in 0..<60 { step(1 / 60, heard, wanted) }
            since = 0
            return
        }
        let passed = Float(now.timeIntervalSince(last))
        guard passed > 0 else { return }
        self.last = now
        step(min(passed, 0.05), heard, wanted)
    }

    /// Where the sand comes to rest, for a screen that holds still.
    func settle(phase: VoiceCallPhase, heard: Float, inks wanted: [SIMD3<Float>]) {
        guard inks != wanted || self.phase != phase else { return }
        enter(phase)
        inks = wanted
        for _ in 0..<180 { step(1 / 60, heard, wanted) }
        lit = quiet ? 0 : 1
    }

    /// Calls `body` with where each of one ink's grains lies, from -1 to 1 across the plate.
    func eachGrain(of ink: Int, _ body: (Float, Float) -> Void) {
        for grain in stride(from: ink, to: Self.grains, by: Self.inkCount) { body(u[grain], v[grain]) }
    }

    private func enter(_ next: VoiceCallPhase) {
        guard next != phase else { return }
        phase = next
        since = 0
    }

    private func step(_ dt: Float, _ heard: Float, _ wanted: [SIMD3<Float>]) {
        since += dt
        level += ((quiet ? 0 : heard) - level) * min(1, dt * 14)
        energy += (wantedEnergy - energy) * min(1, dt * 6)
        lit += ((quiet ? 0 : 1) - lit) * min(1, dt * 3)
        turn += dt * spin
        let ease = min(1, dt * 1.8)
        n += (Float(figure / 10) - n) * ease
        m += (Float(figure % 10) - m) * ease
        let tinted = min(1, dt * 3)
        for ink in inks.indices { inks[ink] += (wanted[ink] - inks[ink]) * tinted }
        shake(dt)
    }

    private func shake(_ dt: Float) {
        let a = n * .pi
        let b = m * .pi
        let pull = min(0.5, 6 * dt)
        let loose = (0.003 + 0.045 * energy) * min(2, dt * 60)
        for grain in 0..<Self.grains {
            let x = u[grain]
            let y = v[grain]
            let cosAx = cos(a * x)
            let cosBy = cos(b * y)
            let cosBx = cos(b * x)
            let cosAy = cos(a * y)
            let still = cosAx * cosBy - cosBx * cosAy
            let slopeX = b * sin(b * x) * cosAy - a * sin(a * x) * cosBy
            let slopeY = a * cosBx * sin(a * y) - b * cosAx * sin(b * y)
            let steep = slopeX * slopeX + slopeY * slopeY + 4
            let jolt = loose * (abs(still) + 0.15)
            var nextX = x - still * slopeX / steep * pull + (roll() - 0.5) * jolt
            var nextY = y - still * slopeY / steep * pull + (roll() - 0.5) * jolt
            let out = (nextX * nextX + nextY * nextY).squareRoot()
            if out > Self.edge {
                nextX *= Self.edge / out
                nextY *= Self.edge / out
            }
            u[grain] = nextX
            v[grain] = nextY
            if roll() < 0.0012 { spawn(grain) }
        }
    }

    private var quiet: Bool { phase == .muted }

    private var wantedEnergy: Float {
        switch phase {
        case .muted: 0.02
        case .thinking: 0.16
        case .bargeIn: max(0.35, 1 - since)
        case .listening, .speaking, .unknown: 0.22 + level * 0.95
        }
    }

    private var spin: Float {
        switch phase {
        case .thinking: 0.5
        case .muted: 0.01
        case .listening, .speaking, .bargeIn, .unknown: 0.04
        }
    }

    /// The plate's two counts of waves, as the two digits of one number.
    private var figure: Int {
        switch phase {
        case .thinking: Self.thinkingFigures[Int(since / 1.3) % Self.thinkingFigures.count]
        case .speaking: Self.speakingFigures[Int(since / 1.8) % Self.speakingFigures.count]
        case .bargeIn: since < 0.9 ? 14 : 35
        case .listening, .muted, .unknown: 35
        }
    }

    private func spawn(_ grain: Int) {
        let out = roll().squareRoot() * 0.94
        let angle = roll() * 2 * .pi
        u[grain] = out * cos(angle)
        v[grain] = out * sin(angle)
    }

    /// The next number from 0 to 1; the system's own source is too slow to ask thousands of times a frame.
    private func roll() -> Float {
        seed ^= seed << 13
        seed ^= seed >> 17
        seed ^= seed << 5
        return Float(seed >> 8) / Float(1 << 24)
    }
}
