import SwiftUI
import UIKit

/// Starts dictation into the composer.
struct DictateButton: View {
    @Environment(\.palette) private var palette
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            IconView(icon: Icons.mic, size: 17)
                .foregroundStyle(palette.inkDim)
                .frame(width: 32, height: 34)
                .contentShape(Circle())
        }
        .buttonStyle(ActiveFill(radius: 17))
        .accessibilityLabel("Dictate")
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
