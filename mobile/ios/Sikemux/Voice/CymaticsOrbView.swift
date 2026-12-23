import SwiftUI

/// Audio-reactive Cymatics (Chladni nodal) particle field orb matching the approved Aura Noir mockup and Mac GPUI orb.
/// Uses `TimelineView(.animation(paused:))` so it runs at 0 Hz when muted, idle, or under Reduce Motion.
struct CymaticsOrbView: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let phase: VoiceCallPhase
    let rmsLevel: Float
    let diameter: CGFloat

    private var paused: Bool {
        reduceMotion || phase == .muted
    }

    var body: some View {
        TimelineView(.animation(minimumInterval: 1.0 / 30.0, paused: paused)) { timeline in
            let t = paused ? 0.0 : timeline.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 3600)
            Canvas { context, size in
                drawField(context: &context, size: size, timeSecs: Float(t))
            }
        }
        .frame(width: diameter, height: diameter)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(phase.label)
    }

    private func drawField(context: inout GraphicsContext, size: CGSize, timeSecs: Float) {
        let style = orbStyle()
        let cx = Float(size.width) * 0.5
        let cy = Float(size.height) * 0.5
        let maxR = max(8, min(Float(size.width), Float(size.height)) * 0.46)
        let energy = min(1.15, style.energy + (phase == .muted ? 0 : rmsLevel * 0.35))
        let isLarge = diameter >= 100

        // Soft ambient halo behind nodal field.
        let haloR = maxR * (1.02 + 0.04 * energy * sin(timeSecs * 1.9))
        let haloRect = CGRect(
            x: CGFloat(cx - haloR), y: CGFloat(cy - haloR), width: CGFloat(haloR * 2), height: CGFloat(haloR * 2))
        context.fill(Path(ellipseIn: haloRect), with: .color(style.primary.opacity(phase == .muted ? 0.05 : 0.13)))

        let innerR = maxR * (0.56 + 0.05 * energy * cos(timeSecs * 2.5 + 1.1))
        let innerRect = CGRect(
            x: CGFloat(cx - innerR), y: CGFloat(cy - innerR), width: CGFloat(innerR * 2), height: CGFloat(innerR * 2))
        context.fill(Path(ellipseIn: innerRect), with: .color(style.secondary.opacity(phase == .muted ? 0.04 : 0.15)))

        // Thin circular horizon ring.
        let ringDots = isLarge ? 48 : 24
        let ringDotSize: Float = isLarge ? 1.5 : 1.1
        let ringColor = style.primary.opacity(phase == .muted ? 0.14 : 0.24)
        for i in 0..<ringDots {
            let theta = (Float(i) / Float(ringDots)) * (.pi * 2) + timeSecs * style.spin * 0.25
            let rx = cx + cos(theta) * maxR
            let ry = cy + sin(theta) * maxR
            let rect = CGRect(
                x: CGFloat(rx - ringDotSize * 0.5), y: CGFloat(ry - ringDotSize * 0.5),
                width: CGFloat(ringDotSize), height: CGFloat(ringDotSize)
            )
            context.fill(Path(ellipseIn: rect), with: .color(ringColor))
        }

        // Chladni nodal particles across concentric polar rings.
        let rings = isLarge ? 9 : 5
        let drift = timeSecs * style.spin
        let breathe = 1.0 + 0.06 * energy * sin(timeSecs * 2.7)

        for ring in 1...rings {
            let frac = Float(ring) / (Float(rings) + 0.35)
            let count = max(6, ring * 7)
            for k in 0..<count {
                let baseTheta = (Float(k) / Float(count)) * (.pi * 2) + Float(ring) * 0.41 + drift * 0.35
                let u = frac * cos(baseTheta) * .pi
                let v = frac * sin(baseTheta) * .pi
                let chladni =
                    cos(style.nMode * u + drift) * cos(style.mMode * v - drift * 0.6)
                    - cos(style.mMode * u - drift * 0.5) * cos(style.nMode * v + drift)
                let nodal = pow(1.0 - min(abs(chladni) * 0.82, 1.0), 1.8)
                guard nodal >= 0.14 else { continue }
                let radialNudge = 1.0 + 0.08 * energy * chladni * sin(timeSecs * 3.1)
                let r = maxR * frac * breathe * radialNudge
                let x = cx + cos(baseTheta) * r
                let y = cy + sin(baseTheta) * r
                let mix = min(1, max(0, frac * 0.65 + (sin(baseTheta) * 0.5 + 0.5) * 0.35))
                let baseColor = mix > 0.58 ? style.secondary : style.primary
                let alpha = Double(min(0.96, max(0.08, 0.16 + 0.78 * nodal * (0.45 + 0.55 * energy))))
                let dotR: Float = isLarge ? (1.15 + nodal * 1.95) : (0.9 + nodal * 1.1)
                let rect = CGRect(
                    x: CGFloat(x - dotR), y: CGFloat(y - dotR),
                    width: CGFloat(dotR * 2), height: CGFloat(dotR * 2)
                )
                context.fill(Path(ellipseIn: rect), with: .color(baseColor.opacity(alpha)))
            }
        }
    }

    private func orbStyle() -> (
        primary: Color, secondary: Color, nMode: Float, mMode: Float, energy: Float, spin: Float
    ) {
        switch phase {
        case .listening, .unknown: (palette.accent, palette.live, 2, 3, 0.72, 0.42)
        case .thinking: (palette.warn, palette.accent, 3, 4, 0.80, 0.75)
        case .speaking: (palette.accent, palette.live, 3, 5, 1.00, 0.62)
        case .bargeIn: (palette.live, palette.accent, 2, 5, 0.95, 0.95)
        case .muted: (palette.tertiary, palette.inkFaint, 2, 2, 0.22, 0.0)
        }
    }
}

/// Compact vertical waveform bars used in the composer Live Call button, dictation bar, minimized bar, and Live badge.
struct VoiceWaveformBars: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let heights: [CGFloat]
    var barWidth: CGFloat = 2
    var gap: CGFloat = 2
    let color: Color
    var active: Bool = false
    var rmsLevel: Float = 0

    var body: some View {
        let animate = active && !reduceMotion
        TimelineView(.animation(minimumInterval: 1.0 / 24.0, paused: !animate)) { timeline in
            let t = animate ? timeline.date.timeIntervalSinceReferenceDate : 0
            HStack(spacing: gap) {
                ForEach(Array(heights.enumerated()), id: \.offset) { idx, base in
                    let wave = sin(t * 5.2 + Double(idx) * 1.15) * 0.5 + 0.5
                    let amp = 0.55 + Double(rmsLevel) * 0.35
                    let h: CGFloat = animate ? max(3, base * CGFloat(0.45 + amp * wave)) : base
                    Capsule()
                        .fill(color)
                        .frame(width: barWidth, height: h)
                }
            }
        }
    }
}

/// Subtle `Live` badge displayed on the active agent row while a Live Voice Call is running.
struct VoiceLiveBadge: View {
    @Environment(\.palette) private var palette

    var body: some View {
        HStack(spacing: 4) {
            VoiceWaveformBars(heights: [4, 8, 5], barWidth: 1.6, gap: 1.5, color: palette.live, active: true)
            Text("Live")
                .font(Theme.ui(10.5, .semibold))
                .foregroundStyle(palette.live)
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(Capsule().fill(palette.live.opacity(0.14)))
        .overlay(Capsule().strokeBorder(palette.live.opacity(0.3), lineWidth: 1))
    }
}
