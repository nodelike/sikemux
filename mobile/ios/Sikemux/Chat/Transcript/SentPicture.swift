import SwiftUI

/// A picture the person sent along, small and at its own shape; a tap opens it over the chat.
struct SentPicture: View {
    let path: String
    @State private var measured: CGSize?
    @State private var failed = false

    private static let most = CGSize(width: 192, height: 108)

    var body: some View {
        let item = StripPicture(image: MdElement.Img(src: path, alt: ""), source: .host(path), link: nil)
        if failed {
            SingleFailedPicture(item: item).frame(maxWidth: Self.most.width)
        } else {
            let natural = measured ?? PictureSizeCache.size(for: item.source) ?? Self.most
            let scale = min(Self.most.width / natural.width, Self.most.height / natural.height, 1)
            StripPictureTile(
                item: item, cornerRadius: Radius.row, onMeasured: { measured = $0 }, onFailed: { failed = true }
            )
            .frame(width: natural.width * scale, height: natural.height * scale)
        }
    }
}
