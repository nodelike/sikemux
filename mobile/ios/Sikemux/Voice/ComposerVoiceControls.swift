import SwiftUI
import UIKit

/// Inline Mic button + Wave Live Call button inside the composer bar.
/// When text/attachments are present, the Wave button morphs cleanly to the caller's SendCircle.
struct ComposerVoiceActions: View {
    @Environment(\.palette) private var palette

    let core: String
    let agentId: String
    let agentName: String
    let project: String?
    let sendable: Bool
    let running: Bool
    let uploading: Bool
    let onDictate: () -> Void
    let onStartCall: () -> Void

    var body: some View {
        HStack(spacing: 4) {
            Button {
                onDictate()
            } label: {
                Image(systemName: "mic")
                    .font(.system(size: 15, weight: .medium))
                    .foregroundStyle(palette.inkDim)
                    .frame(width: 32, height: 34)
                    .contentShape(Circle())
            }
            .buttonStyle(ActiveFill(radius: 17))
            .disabled(uploading)
            .opacity(uploading ? 0.4 : 1)
            .accessibilityLabel("Dictate")

            if !sendable && !running {
                Button {
                    onStartCall()
                } label: {
                    VoiceWaveformBars(
                        heights: [6, 12, 16, 10, 6],
                        barWidth: 2,
                        gap: 2,
                        color: palette.ground,
                        active: false
                    )
                    .frame(width: 34, height: 34)
                    .background(Circle().fill(palette.ink))
                }
                .buttonStyle(PressFade())
                .disabled(uploading)
                .opacity(uploading ? 0.4 : 1)
                .accessibilityLabel("Start live voice call")
            }
        }
    }
}

/// Inline cleaned dictation view shown inside `ComposerCard` while recording or polishing.
struct ComposerDictationPanel: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let state: VoiceDictationState
    let onCancel: () -> Void
    let onInsert: () -> Void
    let onInsertAndSend: () -> Void

    private var polishing: Bool { state.phase == .polishing }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !state.partialText.isEmpty {
                Text(state.partialText)
                    .font(Theme.ui(14))
                    .foregroundStyle(polishing ? palette.secondary : palette.ink)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                Text(polishing ? String(localized: "Cleaning up…") : String(localized: "Listening…"))
                    .font(Theme.ui(14))
                    .foregroundStyle(palette.tertiary)
            }

            HStack(spacing: 8) {
                VoiceWaveformBars(
                    heights: [6, 12, 16, 11, 15, 9, 6],
                    barWidth: 2.2,
                    gap: 2.5,
                    color: polishing ? palette.warn : palette.accent,
                    active: !polishing,
                    rmsLevel: state.rmsLevel
                )
                .frame(height: 18)

                TimelineView(.periodic(from: .now, by: 1.0)) { _ in
                    Text(formatVoiceElapsed(state.elapsedMs))
                        .font(Theme.mono(11.5))
                        .foregroundStyle(palette.tertiary)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(Capsule().fill(palette.raised))
                        .overlay(Capsule().strokeBorder(palette.border, lineWidth: 1))
                }

                Spacer(minLength: 4)

                Button(action: onCancel) {
                    Image(systemName: "xmark")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(palette.secondary)
                        .frame(width: 32, height: 32)
                        .background(Circle().fill(palette.raised))
                        .overlay(Circle().strokeBorder(palette.border, lineWidth: 1))
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Discard dictation")

                Button(action: onInsert) {
                    Image(systemName: "checkmark")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(palette.ink)
                        .frame(width: 32, height: 32)
                        .background(Circle().fill(palette.raised))
                        .overlay(Circle().strokeBorder(palette.borderStrong, lineWidth: 1))
                }
                .buttonStyle(PressFade())
                .disabled(polishing)
                .opacity(polishing ? 0.5 : 1)
                .accessibilityLabel("Keep as draft")

                Button(action: onInsertAndSend) {
                    if polishing {
                        ProgressView()
                            .tint(palette.ground)
                            .scaleEffect(0.75)
                            .frame(width: 34, height: 34)
                            .background(Circle().fill(palette.accent))
                    } else {
                        IconView(icon: Icons.arrowUp, size: 16)
                            .foregroundStyle(palette.ground)
                            .frame(width: 34, height: 34)
                            .background(Circle().fill(palette.accent))
                    }
                }
                .buttonStyle(PressFade())
                .disabled(polishing)
                .accessibilityLabel("Insert and send")
            }
        }
        .padding(.horizontal, 2)
        .padding(.vertical, 4)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.18), value: state.phase)
    }
}

/// Convenience wrapper that connects `ComposerDictationPanel` to `VoiceStore` + `ChatSession`.
struct ComposerDictationHost: View {
    let session: ChatSession
    let onSend: () -> Void

    var body: some View {
        let voice = VoiceStore.shared
        ComposerDictationPanel(
            state: voice.dictation,
            onCancel: voice.cancelDictation,
            onInsert: {
                voice.finishDictation(draftContext: session.draftText) { spoken in
                    session.setDraft(joinVoiceTranscript(before: session.draftText, spoken: spoken))
                }
            },
            onInsertAndSend: {
                voice.finishDictation(draftContext: session.draftText) { spoken in
                    session.setDraft(joinVoiceTranscript(before: session.draftText, spoken: spoken))
                    onSend()
                }
            }
        )
    }
}

/// Compact inline notice shown above the composer when dictation hits an older core, offline host, or denied mic.
struct ComposerVoiceBanner: View {
    @Environment(\.palette) private var palette

    let message: String
    let opensSettings: Bool
    let onDismiss: () -> Void

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        HStack(spacing: 8) {
            Image(systemName: "mic.slash")
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(palette.warn)
            Text(message)
                .font(Theme.ui(12.5))
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
            if opensSettings {
                Button("Settings") {
                    if let url = URL(string: UIApplication.openSettingsURLString) {
                        UIApplication.shared.open(url)
                    }
                }
                .font(Theme.ui(12.5, .medium))
                .foregroundStyle(palette.accent)
                .buttonStyle(PressFade())
            }
            Button(action: onDismiss) {
                Image(systemName: "xmark")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(palette.tertiary)
                    .frame(width: 24, height: 24)
            }
            .buttonStyle(PressFade())
            .accessibilityLabel("Dismiss")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(shape.fill(palette.raised))
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
        .padding(.bottom, 8)
    }
}
