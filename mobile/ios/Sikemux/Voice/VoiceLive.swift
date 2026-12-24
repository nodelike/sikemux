import SwiftUI

/// Says a call is on.
struct VoiceLiveDot: View {
    @Environment(\.palette) private var palette
    var size: CGFloat = 7

    var body: some View {
        Circle().fill(palette.live).frame(width: size, height: size).accessibilityHidden(true)
    }
}

/// Says a chat has a call on.
struct VoiceLiveBadge: View {
    @Environment(\.palette) private var palette

    var body: some View {
        HStack(spacing: 4) {
            VoiceLiveDot(size: 5)
            Text("Live").font(Theme.mono(10)).foregroundStyle(palette.live)
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(Capsule().fill(palette.live.opacity(0.14)))
        .overlay(Capsule().strokeBorder(palette.live.opacity(0.35), lineWidth: 1))
    }
}

/// How long someone has been talking, counting on its own.
struct VoiceClock: View {
    @Environment(\.palette) private var palette
    let started: Date
    var size: CGFloat = 11.5

    var body: some View {
        TimelineView(.periodic(from: started, by: 1)) { timeline in
            Text(formatVoiceElapsed(Int(timeline.date.timeIntervalSince(started) * 1000)))
                .font(Theme.mono(size))
                .foregroundStyle(palette.tertiary)
        }
    }
}

/// A call put away to one line over the screens, so its person can read chats while they talk.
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
                    VoiceLiveDot()
                    VoiceGlyph(
                        ink: call.muted ? palette.tertiary : palette.accent, height: 18, swinging: !call.muted)
                    Text(call.displayAgentName)
                        .font(Theme.ui(13.5, .medium))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                    Text(call.phase.label)
                        .font(Theme.ui(12.5))
                        .foregroundStyle(palette.tertiary)
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    VoiceClock(started: call.startedAt)
                }
                .frame(maxHeight: .infinity)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Return to live voice call with \(call.displayAgentName)")

            button(
                call.muted ? Icons.micOff : Icons.mic,
                call.muted ? String(localized: "Unmute") : String(localized: "Mute"),
                fill: .clear, tint: call.muted ? palette.ink : palette.secondary, action: onToggleMute)
            button(
                Icons.close, String(localized: "End live call"), fill: palette.danger, tint: palette.sunken,
                action: onEnd)
        }
        .padding(.leading, 14)
        .padding(.trailing, 6)
        .frame(height: 44)
        .background(shape.fill(palette.raised))
        .overlay(shape.strokeBorder(palette.borderStrong, lineWidth: 1))
    }

    private func button(
        _ icon: IconDef, _ label: String, fill: Color, tint: Color, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            IconView(icon: icon, size: 16)
                .foregroundStyle(tint)
                .frame(width: 32, height: 32)
                .background(Circle().fill(fill))
                .contentShape(Circle())
        }
        .buttonStyle(PressFade())
        .accessibilityLabel(label)
    }
}
