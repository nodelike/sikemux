import SwiftUI

/// Segmented `Chat detail` picker (`Quiet` | `Compact` | `Full`) inside AccountSheet Preferences.
struct ChatDetailRow: View {
    @Environment(\.palette) private var palette
    private let store = ChatDetailStore.shared

    var body: some View {
        let selection = Binding<ChatDetail>(
            get: { store.detail },
            set: { store.set($0) }
        )
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                IconView(icon: Icons.eye, size: 18)
                    .foregroundStyle(palette.secondary)
                    .frame(width: 18, height: 18)
                Text("Chat detail")
                    .font(Theme.ui(14.5, .medium))
                    .tracking(-0.15)
                    .foregroundStyle(palette.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            Track(
                options: ChatDetail.choices.map { Track.Option(value: $0, label: $0.label) },
                value: selection
            )
            .padding(.leading, 30)
            Text(store.detail.caption)
                .font(Theme.ui(12))
                .foregroundStyle(palette.tertiary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.leading, 30)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }
}
