import SwiftUI

/// A call's orb: fine grains of light gathering on the still lines of a sounding plate.
struct CymaticsOrbView: View {
    @Environment(\.self) private var environment
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let phase: VoiceCallPhase
    let rmsLevel: Float
    var diameter: CGFloat = 310

    @State private var sand: OrbSand?
    @State private var rested = false

    private static let grain: CGFloat = 1.5
    private static let alphas = [0.6, 0.78, 0.62, 0.51]

    var body: some View {
        let inks = inks
        TimelineView(.animation(minimumInterval: 1 / 60, paused: reduceMotion || rested)) { timeline in
            Canvas { context, size in
                guard let sand else { return }
                if reduceMotion {
                    sand.settle(phase: phase, heard: rmsLevel, inks: inks)
                } else {
                    sand.run(to: timeline.date, phase: phase, heard: rmsLevel, inks: inks)
                }
                draw(sand, in: context, size: size)
            }
        }
        .frame(width: diameter, height: diameter)
        .onAppear { if sand == nil { sand = OrbSand(phase: phase) } }
        .task(id: phase) {
            // Muted sand comes to rest and then costs nothing.
            rested = false
            guard phase == .muted else { return }
            try? await Task.sleep(for: .seconds(OrbSand.restsAfter))
            if !Task.isCancelled { rested = true }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(phase.label)
    }

    private func draw(_ sand: OrbSand, in context: GraphicsContext, size: CGSize) {
        let center = CGPoint(x: size.width / 2, y: size.height / 2)
        let reach = min(size.width, size.height)
        let radius = reach * 0.4 * CGFloat(1 + sand.level * 0.07)
        let lit = (palette.isLight ? 0.05 : 0.1) + 0.14 * Double(sand.level)
        context.fill(
            Path(ellipseIn: CGRect(origin: .zero, size: size)),
            with: .radialGradient(
                Gradient(colors: [palette.accent.opacity(lit * Double(sand.lit)), palette.accent.opacity(0)]),
                center: center, startRadius: 0, endRadius: reach / 2))
        if sand.phase == .bargeIn, sand.since < 1 {
            let ring = radius * CGFloat(0.35 + sand.since * 1.05)
            context.stroke(
                Path(ellipseIn: CGRect(x: center.x - ring, y: center.y - ring, width: ring * 2, height: ring * 2)),
                with: .color(palette.warn.opacity(Double(1 - sand.since) * 0.5)), lineWidth: 1.5)
        }
        var plate = context
        plate.translateBy(x: center.x, y: center.y)
        plate.rotate(by: .radians(Double(sand.turn)))
        // Grains add up to light on a dark screen, and lie on a light one as ink does.
        if !palette.isLight { plate.blendMode = .plusLighter }
        for (ink, tint) in sand.inks.enumerated() {
            var grains = Path()
            sand.eachGrain(of: ink) { x, y in
                grains.addEllipse(
                    in: CGRect(
                        x: CGFloat(x) * radius - Self.grain / 2, y: CGFloat(y) * radius - Self.grain / 2,
                        width: Self.grain, height: Self.grain))
            }
            let color = Color(.sRGB, red: Double(tint.x), green: Double(tint.y), blue: Double(tint.z))
            plate.fill(grains, with: .color(color.opacity(Self.alphas[ink])))
        }
    }

    /// The deep, tint, other and bright inks of a state's sand.
    private var inks: [SIMD3<Float>] {
        func parts(_ color: Color) -> SIMD3<Float> {
            let made = color.resolve(in: environment)
            return SIMD3(made.red, made.green, made.blue)
        }
        func mix(_ from: SIMD3<Float>, _ to: SIMD3<Float>, _ share: Float) -> SIMD3<Float> {
            from + (to - from) * share
        }
        let accent = parts(palette.accent)
        let sunken = parts(palette.sunken)
        let deep = mix(accent, sunken, palette.isLight ? 0.4 : 0.5)
        let bright = palette.isLight ? mix(accent, parts(palette.ink), 0.5) : mix(accent, SIMD3(1, 1, 1), 0.8)
        switch phase {
        case .muted:
            let tertiary = parts(palette.tertiary)
            return [parts(palette.rest), tertiary, tertiary, parts(palette.secondary)]
        case .thinking:
            return [
                deep, mix(accent, sunken, 0.25), mix(accent, parts(palette.secondary), 0.3), mix(bright, accent, 0.3),
            ]
        case .speaking: return [deep, accent, parts(palette.cmd), bright]
        case .bargeIn: return [deep, accent, parts(palette.warn), bright]
        case .listening, .unknown: return [deep, accent, accent, bright]
        }
    }
}
