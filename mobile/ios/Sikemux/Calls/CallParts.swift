import SwiftUI
import UIKit

/// Where a do call's task is done, or what a look call shows: the service's mark, the link's words and its address.
struct CallLinkTile: View {
    @Environment(\.palette) private var palette
    @Environment(\.openURL) private var openURL
    let link: CallLink
    let opened: () -> Void

    var body: some View {
        let url = URL(string: link.url)
        Button {
            Haptics.select()
            if let url { openURL(url) }
            opened()
        } label: {
            HStack(spacing: 10) {
                IconView(icon: url.flatMap(ServiceMark.of).flatMap { Icons.named($0) } ?? Icons.globe, size: 14)
                    .foregroundStyle(palette.secondary)
                Text(link.label).font(Theme.ui(14.5, .medium)).foregroundStyle(palette.ink).lineLimit(1)
                    .layoutPriority(1)
                if link.label != link.url {
                    Text(link.url).font(Theme.ui(12.5)).foregroundStyle(palette.tertiary).lineLimit(1)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 44)
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(palette.composer))
            .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(palette.border, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .accessibilityAddTraits(.isLink)
    }
}

/// The radio of an option on a call.
struct CallChoiceMark: View {
    @Environment(\.palette) private var palette
    let on: Bool

    var body: some View {
        Group {
            if on {
                Circle().strokeBorder(palette.accent, lineWidth: 5).background(Circle().fill(palette.ground))
            } else {
                Circle().strokeBorder(palette.inkFaint, lineWidth: 1.5)
            }
        }
        .frame(width: 18, height: 18)
    }
}

/// A picture a call names on the host, fetched to this phone. `whole` shows all of its picture
/// rather than filling the frame.
struct CallPicture: View {
    @Environment(\.palette) private var palette
    let core: String
    let path: String?
    var whole = false
    @State private var image: UIImage?

    var body: some View {
        palette.sunken
            .overlay {
                if let image {
                    Image(uiImage: image).resizable().aspectRatio(contentMode: whole ? .fit : .fill)
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(palette.border, lineWidth: 1))
            .task(id: path) {
                image = nil
                guard let path = path.flatMap(HostFiles.imagePath),
                    let file = await HostFiles.shared.read(core: core, path: path)
                else { return }
                image = await Task.detached(priority: .userInitiated) { UIImage(contentsOfFile: file.path) }.value
            }
    }
}
