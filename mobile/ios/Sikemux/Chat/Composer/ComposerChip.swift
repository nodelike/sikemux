import SwiftUI

/// A link or text riding beside the composer's words until the message is sent.
struct ComposerChip: View {
    @Environment(\.palette) private var palette
    let chip: ChatContext
    let onRemove: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            ChipFace(uri: chip.uri)
            Text(chip.title).font(Theme.ui(12.5, .medium)).foregroundStyle(palette.ink).lineLimit(1)
        }
        .padding(.leading, 6)
        .padding(.trailing, 28)
        .frame(maxWidth: 220, minHeight: 44, maxHeight: 44, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 9).fill(palette.sunken))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(palette.border, lineWidth: 1))
        .overlay(alignment: .topTrailing) {
            Button(action: onRemove) {
                IconView(icon: Icons.close, size: 10).foregroundStyle(palette.ground)
                    .frame(width: 18, height: 18)
                    .background(Circle().fill(palette.ink))
                    .padding(3)
                    .contentShape(Rectangle().inset(by: -10))
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Remove \(chip.title)")
        }
    }
}

/// A link's site icon, an earlier chat's agent, or the text glyph for anything else.
private struct ChipFace: View {
    @Environment(\.palette) private var palette
    let uri: String

    var body: some View {
        let host = uri.firstMatch(of: /^https?:\/\/([^\/?#]+)/.ignoresCase())?.1
        let earlier = uri.firstMatch(of: /^sikemux:\/\/earlier\/([^\/]+)\//)?.1
        ZStack {
            if let earlier {
                AgentMark(provider: String(earlier), size: 16)
            } else if let host, let icon = URL(string: "https://\(host)/favicon.ico") {
                AsyncImage(url: icon) { phase in
                    if let image = phase.image {
                        image.resizable().frame(width: 16, height: 16).clipShape(RoundedRectangle(cornerRadius: 3))
                    } else {
                        IconView(icon: Icons.link, size: 13).foregroundStyle(palette.secondary)
                    }
                }
            } else {
                IconView(icon: Icons.text, size: 13).foregroundStyle(palette.secondary)
            }
        }
        .frame(width: 30, height: 30)
        .background(RoundedRectangle(cornerRadius: 6).fill(palette.raised))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(palette.border, lineWidth: 1))
    }
}
