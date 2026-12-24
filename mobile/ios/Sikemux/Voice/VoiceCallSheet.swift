import SwiftUI

/// A live call at full height: the orb, what the agent is doing, the last words said, and three controls.
struct VoiceCallSheet: View {
    @Environment(\.palette) private var palette
    let call: VoiceCallSessionState
    let onBargeIn: () -> Void
    let onToggleMute: () -> Void
    let onToggleCaptions: () -> Void
    let onMinimize: () -> Void
    let onEnd: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            topLine
            if let notice = call.notice {
                Text(notice)
                    .font(Theme.ui(12))
                    .foregroundStyle(palette.warn)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 30)
                    .padding(.top, 10)
            }
            Spacer(minLength: 0)
            Button(action: onBargeIn) {
                CymaticsOrbView(phase: call.phase, rmsLevel: call.rmsLevel)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(call.phase.label)
            .accessibilityHint("Tap to interrupt or speak now")
            stateLine
            Spacer(minLength: 0)
            captions
            controls
        }
        .padding(.top, 8)
        .padding(.bottom, 24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(backdrop.ignoresSafeArea())
    }

    private var backdrop: some View {
        GeometryReader { room in
            palette.sunken.overlay(
                RadialGradient(
                    colors: [palette.accent.opacity(0.1), palette.accent.opacity(0)],
                    center: UnitPoint(x: 0.5, y: 0.4), startRadius: 0, endRadius: room.size.width * 0.8))
        }
    }

    private var topLine: some View {
        HStack(spacing: 0) {
            cornerButton(
                Icons.chevron, String(localized: "Minimize the call"), tint: palette.secondary, turn: 90,
                action: onMinimize)
            HStack(spacing: 8) {
                VoiceLiveDot()
                Text(call.displayAgentName)
                    .font(Theme.ui(15, .semibold))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                VoiceClock(started: call.startedAt, size: 12)
            }
            .frame(maxWidth: .infinity)
            cornerButton(
                Icons.captions, String(localized: "Live captions"),
                tint: call.captionsOn ? palette.accent : palette.tertiary, action: onToggleCaptions
            )
            .accessibilityValue(call.captionsOn ? "On" : "Off")
        }
        .padding(.horizontal, 12)
    }

    private func cornerButton(
        _ icon: IconDef, _ label: String, tint: Color, turn: Double = 0, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            IconView(icon: icon, size: 20)
                .rotationEffect(.degrees(turn))
                .foregroundStyle(tint)
                .frame(width: 44, height: 44)
                .contentShape(Circle())
        }
        .buttonStyle(PressFade())
        .accessibilityLabel(label)
    }

    /// One word for what the call is doing, or the work the agent has gone off to do.
    private var stateLine: some View {
        Group {
            if let work = call.statusText, !work.isEmpty {
                HStack(spacing: 8) {
                    Text(work).font(Theme.ui(12.5)).foregroundStyle(palette.secondary).lineLimit(1)
                    WorkingDots()
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(Capsule().fill(palette.raised))
                .overlay(Capsule().strokeBorder(palette.borderStrong, lineWidth: 1))
            } else {
                Text(call.phase.label).font(Theme.ui(13.5, .medium)).foregroundStyle(palette.tertiary)
            }
        }
        .frame(minHeight: 30)
        .padding(.horizontal, 30)
    }

    private var captions: some View {
        VStack(spacing: 8) {
            if call.captionsOn, let now = call.captionNow, !now.isEmpty {
                if let before = call.captionPrev, !before.isEmpty {
                    Text(before).font(Theme.ui(13.5)).foregroundStyle(palette.tertiary).lineLimit(1)
                }
                Text(now).font(Theme.ui(17)).lineSpacing(3).foregroundStyle(palette.ink).lineLimit(4)
            }
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity, minHeight: 74, alignment: .bottom)
        .padding(.horizontal, 30)
    }

    private var controls: some View {
        HStack(spacing: 34) {
            control(
                call.muted ? Icons.micOff : Icons.mic,
                call.muted ? String(localized: "Unmute") : String(localized: "Mute"),
                fill: call.muted ? palette.ink : palette.raised, edge: call.muted ? .clear : palette.borderStrong,
                tint: call.muted ? palette.ground : palette.ink, action: onToggleMute)
            control(
                Icons.message, String(localized: "Chat"), fill: palette.raised, edge: palette.borderStrong,
                tint: palette.ink, action: onMinimize)
            control(
                Icons.close, String(localized: "End"), fill: palette.danger, edge: .clear, tint: palette.sunken,
                action: onEnd)
        }
        .padding(.top, 28)
    }

    private func control(
        _ icon: IconDef, _ label: String, fill: Color, edge: Color, tint: Color, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            VStack(spacing: 8) {
                IconView(icon: icon, size: 24)
                    .foregroundStyle(tint)
                    .frame(width: 62, height: 62)
                    .background(Circle().fill(fill))
                    .overlay(Circle().strokeBorder(edge, lineWidth: 1))
                Text(label).font(Theme.ui(11.5, .medium)).foregroundStyle(palette.tertiary)
            }
        }
        .buttonStyle(PressFade())
        .accessibilityLabel(label)
    }
}

private struct WorkingDots: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        TimelineView(.animation(minimumInterval: 1 / 20, paused: reduceMotion)) { timeline in
            let seconds = timeline.date.timeIntervalSinceReferenceDate
            HStack(spacing: 3) {
                ForEach(0..<3, id: \.self) { dot in
                    let wave = 0.5 + 0.5 * sin(seconds * 5.2 - Double(dot) * 1.05)
                    Circle()
                        .fill(palette.accent)
                        .frame(width: 4, height: 4)
                        .opacity(reduceMotion ? 0.7 : 0.25 + 0.75 * wave)
                }
            }
        }
        .accessibilityHidden(true)
    }
}
