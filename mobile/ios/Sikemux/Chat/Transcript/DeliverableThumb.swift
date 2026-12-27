import SwiftUI
import UIKit

enum DeliverableSlot: Hashable {
    case set
    case item(Int)
}

enum DeliverableIcons {
    static func of(_ kind: DeliverableKind) -> IconDef {
        switch kind {
        case .workbook, .table: Icons.dashboard
        case .deck, .artifact: Icons.presentation
        case .pdf, .document, .markdown: Icons.text
        case .image: Icons.image
        case .html: Icons.globe
        case .code: Icons.code
        case .video: Icons.video
        case .archive: Icons.cube
        case .audio, .file: Icons.file
        }
    }
}

struct DeliverableThumb: View {
    @Environment(\.palette) private var palette
    let core: String?
    let item: DeliverableRef
    @State private var image: UIImage?

    private var loadKey: String {
        let shownAt = core.flatMap { core in
            item.pageId.flatMap { HostArtifacts.of(core).item($0)?.shownAt }
        }
        return "\(core ?? "")|\(item.pageId ?? "")|\(shownAt ?? 0)|\(item.path ?? "")|\(item.kind.rawValue)"
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 6, style: .continuous)
        ZStack {
            palette.sunken
            if let image {
                Image(uiImage: image)
                    .resizable()
                    .aspectRatio(contentMode: .fill)
                    .frame(width: 68, height: 46, alignment: item.pageId != nil ? .top : .center)
                    .clipped()
            } else {
                IconView(icon: DeliverableIcons.of(item.kind), size: 17)
                    .foregroundStyle(palette.inkDim)
            }
        }
        .frame(width: 68, height: 46)
        .clipShape(shape)
        .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
        .task(id: loadKey) {
            guard let core, !core.isEmpty else {
                image = nil
                return
            }
            if let pageId = item.pageId, !pageId.isEmpty {
                let store = HostArtifacts.of(core)
                if let cached = store.cachedPicture(pageId) {
                    image = cached
                    return
                }
                image = nil
                image = await store.picture(pageId)
                return
            }
            if item.kind == .image, let path = item.path.flatMap(HostFiles.imagePath) {
                image = nil
                guard let file = await HostFiles.shared.read(core: core, path: path) else { return }
                image = await Task.detached(priority: .userInitiated) { UIImage(contentsOfFile: file.path) }.value
            } else {
                image = nil
            }
        }
    }
}

/// A picture sent inline as base64.
struct DataPicture {
    let image: UIImage

    init?(base64: String) {
        guard let data = Data(base64Encoded: base64, options: .ignoreUnknownCharacters), let image = UIImage(data: data)
        else { return nil }
        self.image = image
    }
}
