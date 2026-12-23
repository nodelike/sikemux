import SwiftUI

/// Full chat-first Live Voice Call sheet featuring the Cymatics Chladni orb, thinking pill, toggleable live captions,
/// and Mute / Chat (Minimize) / End controls.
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
            topBar
                .padding(.horizontal, 20)
                .padding(.top, 16)

            if let notice = call.notice {
                noticePill(notice)
                    .padding(.top, 10)
                    .padding(.horizontal, 20)
            }

            Spacer(minLength: 16)

            Button(action: onBargeIn) {
                CymaticsOrbView(phase: call.phase, rmsLevel: call.rmsLevel, diameter: 268)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(call.phase.label)
            .accessibilityHint("Tap to interrupt or speak now")

            VStack(spacing: 8) {
                Text(call.phase.label)
                    .font(Theme.ui(16, .semibold))
                    .foregroundStyle(phaseColor)

                if let status = call.statusText, !status.isEmpty {
                    HStack(spacing: 6) {
                        Circle()
                            .fill(palette.live)
                            .frame(width: 6, height: 6)
                        Text("\(call.displayAgentName) · \(status)")
                            .font(Theme.ui(12.5, .medium))
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                    .background(Capsule().fill(palette.composer))
                    .overlay(Capsule().strokeBorder(palette.border, lineWidth: 1))
                }
            }
            .padding(.top, 10)

            if call.captionsOn {
                captionsWell
                    .padding(.horizontal, 20)
                    .padding(.top, 18)
            }

            Spacer(minLength: 20)

            controlsBar
                .padding(.horizontal, 28)
                .padding(.bottom, 28)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(palette.ground.ignoresSafeArea())
    }

    private var topBar: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(call.displayAgentName)
                    .font(Theme.ui(16, .semibold))
                    .foregroundStyle(palette.ink)
                TimelineView(.periodic(from: .now, by: 1.0)) { _ in
                    Text(formatVoiceElapsed(call.elapsedMs))
                        .font(Theme.mono(12))
                        .foregroundStyle(palette.tertiary)
                }
            }
            Spacer()
            Button(action: onToggleCaptions) {
                HStack(spacing: 5) {
                    Image(systemName: "captions.bubble")
                        .font(.system(size: 13, weight: .medium))
                    Text("CC")
                        .font(Theme.ui(12, .semibold))
                }
                .foregroundStyle(call.captionsOn ? palette.ink : palette.tertiary)
                .padding(.horizontal, 11)
                .frame(height: 34)
                .background(
                    Capsule().fill(call.captionsOn ? palette.raised : palette.composer)
                )
                .overlay(
                    Capsule().strokeBorder(call.captionsOn ? palette.borderStrong : palette.border, lineWidth: 1)
                )
            }
            .buttonStyle(PressFade())
            .accessibilityLabel("Live captions")
            .accessibilityValue(call.captionsOn ? "On" : "Off")
        }
    }

    private var captionsWell: some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        return VStack(alignment: .leading, spacing: 6) {
            if let prev = call.captionPrev, !prev.isEmpty {
                Text(prev)
                    .font(Theme.ui(13))
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(2)
            }
            if let now = call.captionNow, !now.isEmpty {
                Text(now)
                    .font(Theme.ui(14, .medium))
                    .foregroundStyle(palette.ink)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                Text(
                    call.muted
                        ? String(localized: "Microphone muted. Tap Unmute to speak.")
                        : String(localized: "Speak naturally. Tap the orb anytime to interrupt.")
                )
                .font(Theme.ui(13))
                .foregroundStyle(palette.tertiary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .background(shape.fill(palette.composer))
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
    }

    private var controlsBar: some View {
        HStack(spacing: 22) {
            callButton(
                systemIcon: call.muted ? "mic.slash.fill" : "mic.fill",
                label: call.muted ? String(localized: "Unmute") : String(localized: "Mute"),
                fill: call.muted ? palette.warn.opacity(0.22) : palette.raised,
                stroke: call.muted ? palette.warn.opacity(0.5) : palette.border,
                tint: call.muted ? palette.warn : palette.ink,
                action: onToggleMute
            )
            callButton(
                systemIcon: "bubble.left.and.bubble.right",
                label: String(localized: "Chat"),
                fill: palette.raised,
                stroke: palette.border,
                tint: palette.ink,
                action: onMinimize
            )
            callButton(
                systemIcon: "xmark",
                label: String(localized: "End"),
                fill: palette.danger,
                stroke: palette.danger,
                tint: .white,
                action: onEnd
            )
        }
    }

    private func callButton(
        systemIcon: String,
        label: String,
        fill: Color,
        stroke: Color,
        tint: Color,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            VStack(spacing: 7) {
                Image(systemName: systemIcon)
                    .font(.system(size: 19, weight: .semibold))
                    .foregroundStyle(tint)
                    .frame(width: 58, height: 58)
                    .background(Circle().fill(fill))
                    .overlay(Circle().strokeBorder(stroke, lineWidth: 1))
                Text(label)
                    .font(Theme.ui(12, .medium))
                    .foregroundStyle(palette.secondary)
            }
        }
        .buttonStyle(PressFade())
        .accessibilityLabel(label)
    }

    private func noticePill(_ text: String) -> some View {
        Text(text)
            .font(Theme.ui(12))
            .foregroundStyle(palette.warn)
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .background(Capsule().fill(palette.raised))
            .overlay(Capsule().strokeBorder(palette.border, lineWidth: 1))
    }

    private var phaseColor: Color {
        switch call.phase {
        case .listening, .unknown: palette.ink
        case .thinking: palette.warn
        case .speaking: palette.accent
        case .bargeIn: palette.live
        case .muted: palette.tertiary
        }
    }
}

/// Slim floating/docked call bar shown when a Live Voice Call is minimized so the user can browse chats & Asks.
struct VoiceMinimizedBar: View {
    @Environment(\.palette) private var palette
    let call: VoiceCallSessionState
    let onOpen: () -> Void
    let onToggleMute: () -> Void
    let onEnd: () -> Void

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        HStack(spacing: 10) {
            Button(action: onOpen) {
                HStack(spacing: 10) {
                    VoiceWaveformBars(
                        heights: [5, 11, 14, 8, 5],
                        barWidth: 2,
                        gap: 1.8,
                        color: call.muted ? palette.tertiary : palette.live,
                        active: !call.muted,
                        rmsLevel: call.rmsLevel
                    )
                    .frame(height: 16)

                    VStack(alignment: .leading, spacing: 1) {
                        HStack(spacing: 6) {
                            Text(call.displayAgentName)
                                .font(Theme.ui(13, .semibold))
                                .foregroundStyle(palette.ink)
                                .lineLimit(1)
                            TimelineView(.periodic(from: .now, by: 1.0)) { _ in
                                Text(formatVoiceElapsed(call.elapsedMs))
                                    .font(Theme.mono(11))
                                    .foregroundStyle(palette.tertiary)
                            }
                        }
                        Text(call.statusText ?? call.phase.label)
                            .font(Theme.ui(11.5))
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 4)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Return to live voice call with \(call.displayAgentName)")

            Button(action: onToggleMute) {
                Image(systemName: call.muted ? "mic.slash.fill" : "mic.fill")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(call.muted ? palette.warn : palette.secondary)
                    .frame(width: 32, height: 32)
                    .background(Circle().fill(palette.raised))
                    .overlay(Circle().strokeBorder(palette.border, lineWidth: 1))
            }
            .buttonStyle(PressFade())
            .accessibilityLabel(call.muted ? "Unmute" : "Mute")

            Button(action: onEnd) {
                Image(systemName: "xmark")
                    .font(.system(size: 12, weight: .bold))
                    .foregroundStyle(.white)
                    .frame(width: 32, height: 32)
                    .background(Circle().fill(palette.danger))
            }
            .buttonStyle(PressFade())
            .accessibilityLabel("End live call")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(shape.fill(palette.composer))
        .overlay(shape.strokeBorder(palette.borderStrong, lineWidth: 1))
        .shadow(color: .black.opacity(0.35), radius: 12, y: 4)
    }
}
