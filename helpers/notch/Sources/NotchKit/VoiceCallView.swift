import SwiftUI

/// Direct `call` RPCs for controlling the active live voice call from the Mac Notch
/// without modifying the mobile wire manifest.
struct VoiceDuetUpdateParams: Encodable {
    let sessionId: String
    var phase: VoiceCallPhase?
    var muted: Bool?
}

struct VoiceDuetStopParams: Encodable {
    let sessionId: String
    var reason: String?
}

struct VoiceDuetUpdateCall: CoreAsk {
    static let op = "call"
    typealias Answer = CoreResponse.Called<VoiceCallSnapshot?>
    let method = "voiceDuetUpdate"
    let params: VoiceDuetUpdateParams
}

struct VoiceDuetStopCall: CoreAsk {
    static let op = "call"
    typealias Answer = CoreResponse.Called<Nothing?>
    let method = "voiceDuetStop"
    let params: VoiceDuetStopParams
}

enum VoiceCallFormatting {
    static func handle(_ name: String) -> String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return "@Chief" }
        return trimmed.hasPrefix("@") ? trimmed : "@\(trimmed)"
    }

    static func elapsed(startedAt: Int, now: Date) -> String {
        let nowMs = Int(now.timeIntervalSince1970 * 1000)
        let seconds = max(0, (nowMs - startedAt) / 1000)
        let mins = seconds / 60
        let secs = seconds % 60
        return String(format: "%d:%02d", mins, secs)
    }

    static func phaseLabel(_ phase: VoiceCallPhase, muted: Bool) -> String {
        if muted || phase == .muted { return "Muted" }
        switch phase {
        case .listening: return "Listening"
        case .thinking: return "Thinking"
        case .speaking: return "Speaking"
        case .bargeIn: return "Go ahead, I stopped"
        case .muted: return "Muted"
        case .unknown: return "Live"
        }
    }

    static func phaseColor(_ phase: VoiceCallPhase, muted: Bool) -> Color {
        if muted || phase == .muted { return Theme.danger }
        switch phase {
        case .listening, .speaking: return Theme.accent
        case .thinking: return Theme.inkDim
        case .bargeIn: return Theme.warn
        case .muted: return Theme.danger
        case .unknown: return Theme.accent
        }
    }
}

/// Compact closed notch wings shown while a live voice call is active:
/// orb dot + 6-bar waveform on the left; elapsed timer, Mute, and red End on the right.
struct VoiceCallClosedWings: View {
    static let leftWidth: CGFloat = 88
    static let rightWidth: CGFloat = 122

    let store: NotchStore
    let call: VoiceCallSnapshot
    let geometry: NotchGeometry

    @Environment(\.stillMarks) private var still
    @State private var hoverMute = false
    @State private var hoverEnd = false

    var body: some View {
        HStack(spacing: 0) {
            HStack(spacing: 8) {
                orbDot
                MiniVoiceBars(phase: call.phase, muted: call.muted, still: still)
            }
            .padding(.leading, 14)
            .frame(width: Self.leftWidth, alignment: .leading)

            Color.clear.frame(width: geometry.notchWidth)

            HStack(spacing: 7) {
                if still {
                    Text(VoiceCallFormatting.elapsed(startedAt: call.startedAt, now: Date()))
                        .font(Theme.ui(11.5, .medium))
                        .monospacedDigit()
                        .foregroundStyle(Theme.inkDim)
                } else {
                    TimelineView(.periodic(from: .now, by: 1)) { context in
                        Text(VoiceCallFormatting.elapsed(startedAt: call.startedAt, now: context.date))
                            .font(Theme.ui(11.5, .medium))
                            .monospacedDigit()
                            .foregroundStyle(Theme.inkDim)
                    }
                }

                Button {
                    Haptics.tick()
                    store.toggleVoiceMute()
                } label: {
                    Image(systemName: call.muted ? "mic.slash.fill" : "mic.fill")
                        .font(.system(size: 11.5, weight: .semibold))
                        .foregroundStyle(call.muted ? Theme.danger : Theme.ink)
                        .frame(width: 24, height: 24)
                        .background(Circle().fill(hoverMute ? Theme.hover : Color.clear))
                        .contentShape(Circle())
                }
                .plainButton()
                .onHover { hoverMute = $0 }
                .help(call.muted ? "Unmute" : "Mute")

                Button {
                    Haptics.tick()
                    store.endVoiceCall()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .bold))
                        .foregroundStyle(Color(hex: "#0b0b0d"))
                        .frame(width: 22, height: 22)
                        .background(Circle().fill(hoverEnd ? Theme.danger.opacity(0.85) : Theme.danger))
                        .contentShape(Circle())
                }
                .plainButton()
                .onHover { hoverEnd = $0 }
                .help("End call")
            }
            .padding(.trailing, 10)
            .frame(width: Self.rightWidth, alignment: .trailing)
        }
        .frame(height: geometry.height)
    }

    private var orbDot: some View {
        Group {
            if call.muted || call.phase == .muted {
                Circle()
                    .fill(Color(hex: "#57545f"))
                    .frame(width: 13, height: 13)
            } else {
                Circle()
                    .fill(
                        RadialGradient(
                            colors: [Color(hex: "#d7c4ff"), Theme.accent, Color(hex: "#3b2b85")],
                            center: UnitPoint(x: 0.38, y: 0.34),
                            startRadius: 0.5,
                            endRadius: 8
                        )
                    )
                    .frame(width: 13, height: 13)
                    .shadow(color: Theme.accent.opacity(0.65), radius: 5)
            }
        }
    }
}

/// 6-bar waveform drawn beside the left orb dot; still in snapshots and zero-spin when muted.
private struct MiniVoiceBars: View {
    let phase: VoiceCallPhase
    let muted: Bool
    let still: Bool

    private static let baseProfile: [CGFloat] = [0.35, 0.72, 1.0, 0.64, 0.85, 0.42]

    var body: some View {
        if still || muted || phase == .muted {
            bars(at: 0)
        } else {
            TimelineView(.periodic(from: .now, by: 0.14)) { context in
                bars(at: context.date.timeIntervalSinceReferenceDate)
            }
        }
    }

    private func bars(at time: Double) -> some View {
        let energy: CGFloat = {
            if muted || phase == .muted { return 0.16 }
            switch phase {
            case .speaking: return 0.95
            case .listening: return 0.72
            case .bargeIn: return 0.86
            case .thinking: return 0.42
            case .muted: return 0.16
            case .unknown: return 0.55
            }
        }()
        let tint: Color = (muted || phase == .muted) ? Theme.inkFaint : VoiceCallFormatting.phaseColor(phase, muted: muted)

        return HStack(alignment: .center, spacing: 2.5) {
            ForEach(0..<6, id: \.self) { index in
                let wave = muted || phase == .muted
                    ? 0.22
                    : (0.45 + 0.55 * abs(sin(time * 3.4 + Double(index) * 0.72)))
                let h = max(3, min(14, 14 * Self.baseProfile[index] * energy * CGFloat(wave)))
                RoundedRectangle(cornerRadius: 1)
                    .fill(tint.opacity(muted ? 0.55 : 0.92))
                    .frame(width: 2, height: h)
            }
        }
        .frame(height: 14)
    }
}

/// Compact Chladni cymatics particle orb rendered inside the expanded notch live call card.
private struct NotchCymaticsOrb: View {
    let phase: VoiceCallPhase
    let muted: Bool
    let still: Bool

    var body: some View {
        if still || muted || phase == .muted {
            canvas(at: 0.4)
        } else {
            TimelineView(.periodic(from: .now, by: 1.0 / 24.0)) { context in
                canvas(at: context.date.timeIntervalSinceReferenceDate)
            }
        }
    }

    private func canvas(at time: Double) -> some View {
        let accent = VoiceCallFormatting.phaseColor(phase, muted: muted)
        let (n, m, speed, spread): (Double, Double, Double, Double) = {
            if muted || phase == .muted { return (1.0, 2.0, 0.0, 0.72) }
            switch phase {
            case .listening: return (2.0, 3.0, 0.7, 0.92)
            case .thinking: return (3.0, 5.0, 1.1, 0.86)
            case .speaking: return (3.0, 4.0, 1.8, 1.0)
            case .bargeIn: return (2.0, 5.0, 1.4, 0.94)
            case .muted: return (1.0, 2.0, 0.0, 0.72)
            case .unknown: return (2.0, 3.0, 0.7, 0.9)
            }
        }()

        return Canvas { ctx, size in
            let cx = size.width / 2
            let cy = size.height / 2
            let radius = min(cx, cy) - 4

            // Soft radial aura behind the nodal ring.
            let glowRect = CGRect(x: cx - radius, y: cy - radius, width: radius * 2, height: radius * 2)
            ctx.fill(
                Path(ellipseIn: glowRect),
                with: .radialGradient(
                    Gradient(colors: [
                        accent.opacity(muted ? 0.14 : 0.32),
                        accent.opacity(muted ? 0.04 : 0.11),
                        Color.clear,
                    ]),
                    center: CGPoint(x: cx, y: cy),
                    startRadius: 2,
                    endRadius: radius
                )
            )

            // Subtle Chladni nodal particle field.
            let rings = 6
            let perRing = 18
            let rot = time * speed * 0.45
            for rIndex in 1...rings {
                let rr = (Double(rIndex) / Double(rings)) * Double(radius) * spread
                for k in 0..<perRing {
                    let theta = (Double(k) / Double(perRing)) * .pi * 2.0 + rot * (rIndex % 2 == 0 ? 1.0 : -0.7)
                    let nx = cos(theta) * (Double(rIndex) / Double(rings))
                    let ny = sin(theta) * (Double(rIndex) / Double(rings))
                    let nodal = abs(
                        cos(n * .pi * nx) * cos(m * .pi * ny)
                            - cos(m * .pi * nx) * cos(n * .pi * ny)
                    )
                    let strength = max(0.0, 1.0 - nodal * 1.15)
                    guard strength > 0.15 else { continue }
                    let px = cx + CGFloat(cos(theta) * rr)
                    let py = cy + CGFloat(sin(theta) * rr)
                    let dotR = CGFloat(1.0 + strength * 1.5)
                    let dotRect = CGRect(x: px - dotR, y: py - dotR, width: dotR * 2, height: dotR * 2)
                    let alpha = (muted ? 0.26 : 0.85) * strength
                    ctx.fill(Path(ellipseIn: dotRect), with: .color(accent.opacity(alpha)))
                }
            }

            // Crisp outer hairline ring.
            ctx.stroke(
                Path(ellipseIn: glowRect.insetBy(dx: 3, dy: 3)),
                with: .color(accent.opacity(muted ? 0.25 : 0.42)),
                lineWidth: 1
            )
        }
        .frame(width: 72, height: 72)
    }
}

/// Expanded live call card shown inside the open notch island, mirroring the approved mockup:
/// cymatics orb + Live with @Agent + state/pill + 2-line captions + Mute / Open chat / End pills.
struct VoiceCallExpandedCard: View {
    let store: NotchStore
    let island: IslandModel
    let call: VoiceCallSnapshot

    @Environment(\.stillMarks) private var still

    private var handle: String { VoiceCallFormatting.handle(call.agentName) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .center, spacing: 14) {
                NotchCymaticsOrb(phase: call.phase, muted: call.muted, still: still)

                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 8) {
                        Text(verbatim: "Live with \(handle)")
                            .font(Theme.ui(13.5, .semibold))
                            .foregroundStyle(Theme.ink)
                            .lineLimit(1)
                        Spacer(minLength: 4)
                        if still {
                            Text(VoiceCallFormatting.elapsed(startedAt: call.startedAt, now: Date()))
                                .font(Theme.ui(11.5, .medium))
                                .monospacedDigit()
                                .foregroundStyle(Theme.inkDim)
                        } else {
                            TimelineView(.periodic(from: .now, by: 1)) { context in
                                Text(VoiceCallFormatting.elapsed(startedAt: call.startedAt, now: context.date))
                                    .font(Theme.ui(11.5, .medium))
                                    .monospacedDigit()
                                    .foregroundStyle(Theme.inkDim)
                            }
                        }
                    }

                    if call.phase == .thinking || (call.statusText != nil && !(call.statusText ?? "").isEmpty) {
                        HStack(spacing: 6) {
                            IconView(icon: Icons.brand, size: 11)
                                .foregroundStyle(Theme.accent)
                            Text(call.statusText ?? "\(handle) is thinking")
                                .font(Theme.ui(11.5, .medium))
                                .foregroundStyle(Theme.inkSoft)
                                .lineLimit(1)
                        }
                        .padding(.horizontal, 9)
                        .frame(height: 22)
                        .background(Capsule().fill(Theme.raised))
                        .overlay(Capsule().stroke(Theme.hairline, lineWidth: 1))
                    } else {
                        Text(VoiceCallFormatting.phaseLabel(call.phase, muted: call.muted))
                            .font(Theme.ui(12, .semibold))
                            .foregroundStyle(VoiceCallFormatting.phaseColor(call.phase, muted: call.muted))
                    }

                    if let nowText = call.captionNow, !nowText.isEmpty {
                        HStack(alignment: .firstTextBaseline, spacing: 5) {
                            if let speaker = call.speakerNow, !speaker.isEmpty {
                                Text(verbatim: "\(speaker):")
                                    .font(Theme.ui(12, .semibold))
                                    .foregroundStyle(Theme.inkDim)
                            }
                            Text(nowText)
                                .font(Theme.ui(12.5))
                                .foregroundStyle(Theme.ink)
                                .lineLimit(2)
                                .truncationMode(.tail)
                        }
                        .padding(.top, 2)
                    } else {
                        Text(call.muted ? "Microphone muted. Tap Unmute to speak." : "Speak naturally, interrupt anytime.")
                            .font(Theme.ui(12))
                            .foregroundStyle(Theme.inkDim)
                            .lineLimit(1)
                            .padding(.top, 2)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }

            HStack(spacing: 8) {
                NotchCallPill(
                    title: call.muted ? "Unmute" : "Mute",
                    systemIcon: call.muted ? "mic.slash.fill" : "mic.fill",
                    tint: call.muted ? Theme.danger : Theme.ink,
                    fill: Theme.raised
                ) {
                    Haptics.tick()
                    store.toggleVoiceMute()
                }

                NotchCallPill(
                    title: "Open chat",
                    icon: Icons.message,
                    tint: Theme.ink,
                    fill: Theme.raised
                ) {
                    Haptics.tick()
                    store.openVoiceCallChat()
                    island.set(.closed)
                }

                NotchCallPill(
                    title: "End",
                    systemIcon: "xmark",
                    tint: Color(hex: "#0b0b0d"),
                    fill: Theme.danger
                ) {
                    Haptics.tick()
                    store.endVoiceCall()
                }
            }
            .frame(maxWidth: .infinity, alignment: .center)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .background(
            RoundedRectangle(cornerRadius: 16)
                .fill(Color.white.opacity(0.045))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 16)
                .stroke(Theme.accent.opacity(call.muted ? 0.16 : 0.28), lineWidth: 1)
        )
    }
}

private struct NotchCallPill: View {
    let title: String
    var systemIcon: String? = nil
    var icon: IconDef? = nil
    let tint: Color
    let fill: Color
    let action: () -> Void

    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                if let systemIcon {
                    Image(systemName: systemIcon)
                        .font(.system(size: 11.5, weight: .semibold))
                } else if let icon {
                    IconView(icon: icon, size: 12)
                }
                Text(title)
                    .font(Theme.ui(12, .semibold))
            }
            .foregroundStyle(tint)
            .padding(.horizontal, 13)
            .frame(height: 28)
            .background(Capsule().fill(hovering ? fill.opacity(0.82) : fill))
            .contentShape(Capsule())
        }
        .plainButton()
        .onHover { hovering = $0 }
    }
}
