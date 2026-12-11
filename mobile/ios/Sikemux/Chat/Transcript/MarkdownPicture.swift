import CryptoKit
import SwiftUI
import UIKit

/// Where a markdown picture comes from: a file on the host, or the web.
enum PictureSource: Hashable {
    case host(String)
    case web(URL)

    init?(_ image: MdElement.Img, isLight: Bool = false) {
        let raw = (isLight ? image.light : image.dark) ?? image.src
        if let path = HostFiles.imagePath(raw) {
            self = .host(path)
        } else if let url = TranscriptLink.openable(raw), url.scheme?.lowercased().hasPrefix("http") == true {
            self = .web(url)
        } else {
            return nil
        }
    }

    var name: String {
        switch self {
        case .host(let path): (path as NSString).lastPathComponent
        case .web(let url): url.lastPathComponent.isEmpty ? (url.host ?? "") : url.lastPathComponent
        }
    }
}

/// One picture in a strip, with the link it opens when wrapped in one.
struct StripPicture: Equatable {
    let image: MdElement.Img
    let source: PictureSource
    let link: URL?

    var name: String { image.alt.isEmpty ? source.name : image.alt }
}

/// A run of a paragraph: words, or consecutive pictures drawn together as one strip, as the Mac draws them.
enum ParagraphPiece {
    case words([MdNode])
    case strip([StripPicture], skipped: [MdNode])
}

/// The paragraph cut around its picture strips, or nil when it has none to draw.
func paragraphPieces(_ nodes: [MdNode], isLight: Bool = false) -> [ParagraphPiece]? {
    let found = nodes.map { pictureIn($0, isLight: isLight) }
    guard found.contains(where: { $0 != nil }) else { return nil }

    var pieces: [ParagraphPiece] = []
    var pendingWords: [MdNode] = []

    func flushWords() {
        guard !pendingWords.isEmpty else { return }
        pieces.append(.words(pendingWords))
        pendingWords.removeAll()
    }

    for (index, node) in nodes.enumerated() {
        if let hit = found[index] {
            if case .strip(var items, var skipped) = pieces.last, pendingWords.allSatisfy(isBlankPictureGap) {
                items.append(hit)
                skipped.append(contentsOf: pendingWords)
                pendingWords.removeAll()
                pieces[pieces.count - 1] = .strip(items, skipped: skipped)
            } else {
                flushWords()
                pieces.append(.strip([hit], skipped: []))
            }
        } else {
            pendingWords.append(node)
        }
    }
    flushWords()
    return pieces
}

private func pictureIn(_ node: MdNode, isLight: Bool) -> StripPicture? {
    guard case .element(let element) = node else { return nil }
    switch element {
    case .img(let image):
        guard let source = PictureSource(image, isLight: isLight) else { return nil }
        return StripPicture(image: image, source: source, link: nil)
    case .a(let link):
        guard link.c.count == 1, case .element(.img(let image)) = link.c[0],
            let source = PictureSource(image, isLight: isLight)
        else { return nil }
        return StripPicture(image: image, source: source, link: TranscriptLink.openable(link.href))
    default:
        return nil
    }
}

private func isBlankPictureGap(_ node: MdNode) -> Bool {
    switch node {
    case .text(let text): text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    case .element(.br): true
    default: false
    }
}

/// Words with the picture strips between them stacked as blocks. One `inline` sets every run in order, so the find
/// bar's count carries on across the pictures.
struct PictureParagraph: View {
    let pieces: [ParagraphPiece]
    let inline: Inline
    let style: ProseStyle
    var fading: Fading = []

    private enum Drawn {
        case words(AttributedString)
        case strip([StripPicture])
        case nothing
    }

    var body: some View {
        let lastWords = pieces.lastIndex { if case .words = $0 { true } else { false } }
        let drawn: [Drawn] = pieces.enumerated().map { index, piece in
            switch piece {
            case .words(let nodes):
                let text = inline.string(nodes)
                guard hasVisibleContent(nodes) else { return .nothing }
                return .words(index == lastWords ? text.fading(fading, color: style.color) : text)
            case .strip(let items, let skipped):
                if !skipped.isEmpty { _ = inline.string(skipped) }
                return .strip(items)
            }
        }
        VStack(alignment: .leading, spacing: 10) {
            ForEach(drawn.indices, id: \.self) { index in
                switch drawn[index] {
                case .words(let text): Prose(text: text, style: style)
                case .strip(let items): PictureStrip(items: items)
                case .nothing: EmptyView()
                }
            }
        }
    }
}

/// Pictures laid out side by side as one strip: a lone wide picture fills the column, a lone narrow one is centred
/// up to 440pt tall, and multiple pictures share rows of one height edge to edge before wrapping under 140pt.
struct PictureStrip: View {
    let items: [StripPicture]
    @State private var measured: [PictureSource: CGSize] = [:]
    @State private var singleFailed = false

    private static let cornerRadius: CGFloat = 10

    private func naturalSize(for item: StripPicture) -> CGSize {
        if let known = measured[item.source] ?? PictureSizeCache.size(for: item.source) {
            return known
        }
        if let width = item.image.width, let height = item.image.height, width > 0, height > 0 {
            return CGSize(width: CGFloat(width), height: CGFloat(height))
        }
        if let cached = PictureCache.shared.object(forKey: item.source.key) {
            let size = CGSize(width: max(cached.size.width / 2, 1), height: max(cached.size.height / 2, 1))
            PictureSizeCache.record(size, for: item.source)
            return size
        }
        return PictureStripLayout.unsized
    }

    var body: some View {
        if items.count == 1, singleFailed, let only = items.first {
            SingleFailedPicture(item: only)
                .padding(.vertical, 4)
        } else {
            let naturals = items.map(naturalSize(for:))
            PictureStripLayout(naturals: naturals) {
                ForEach(items.indices, id: \.self) { index in
                    let item = items[index]
                    StripPictureTile(
                        item: item,
                        cornerRadius: Self.cornerRadius,
                        onMeasured: { size in
                            if measured[item.source] != size {
                                measured[item.source] = size
                            }
                        },
                        onFailed: {
                            if items.count == 1 {
                                singleFailed = true
                            }
                        }
                    )
                }
            }
            .padding(.vertical, 4)
            .onChange(of: items) { _, _ in
                singleFailed = false
            }
        }
    }
}

private struct SingleFailedPicture: View {
    @Environment(\.openURL) private var openURL
    @Environment(TranscriptContext.self) private var context: TranscriptContext?
    let item: StripPicture

    var body: some View {
        Button(action: open) { ResourceChip(name: item.name, image: true) }
            .buttonStyle(.plain)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func open() {
        if let link = item.link {
            openURL(link)
            return
        }
        switch item.source {
        case .host(let path):
            guard let context, let core = context.core else { return }
            context.showHostImage(core: core, path: path)
        case .web(let url):
            openURL(url)
        }
    }
}

/// One tile inside a `PictureStrip`, filling the exact frame the strip layout gives it.
private struct StripPictureTile: View {
    @Environment(\.palette) private var palette
    @Environment(\.openURL) private var openURL
    @Environment(TranscriptContext.self) private var context: TranscriptContext?
    let item: StripPicture
    let cornerRadius: CGFloat
    let onMeasured: (CGSize) -> Void
    let onFailed: () -> Void
    @State private var loaded: UIImage?
    @State private var failed = false

    private nonisolated static let pixels: CGFloat = 1600

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: cornerRadius)
        Button(action: open) {
            ZStack {
                shape.fill(palette.raised)
                if let loaded {
                    Image(uiImage: loaded)
                        .resizable()
                        .scaledToFit()
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if failed {
                    ResourceChip(name: item.name, image: true)
                        .padding(.horizontal, 8)
                } else {
                    ProgressView().controlSize(.small).tint(palette.inkDim)
                }
            }
            .clipShape(shape)
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(
            loaded != nil ? "\(item.name), open" : failed ? "\(item.name), open" : "\(item.name), loading"
        )
        .task(id: item.source) { await load() }
    }

    private func load() async {
        failed = false
        if let cached = PictureCache.shared.object(forKey: item.source.key) {
            loaded = cached
            recordSize(of: cached)
            return
        }
        loaded = nil
        let file: URL?
        switch item.source {
        case .host(let path):
            guard let core = context?.core else {
                failed = true
                onFailed()
                return
            }
            file = await HostFiles.shared.read(core: core, path: path)
        case .web(let url):
            file = await WebPictures.read(url)
        }
        guard let file,
            let picture = await Task.detached(operation: { UIImage.thumbnail(of: file, pixels: Self.pixels) }).value
        else {
            failed = true
            onFailed()
            return
        }
        PictureCache.shared.setObject(picture, forKey: item.source.key)
        failed = false
        loaded = picture
        recordSize(of: picture)
    }

    private func recordSize(of picture: UIImage) {
        let natural = CGSize(width: max(picture.size.width / 2, 1), height: max(picture.size.height / 2, 1))
        PictureSizeCache.record(natural, for: item.source)
        onMeasured(natural)
    }

    private func open() {
        if let link = item.link {
            openURL(link)
            return
        }
        switch item.source {
        case .host(let path):
            guard let context, let core = context.core else { return }
            context.showHostImage(core: core, path: path)
        case .web(let url):
            if let loaded, let context {
                context.showImage(loaded, item.name)
            } else {
                openURL(url)
            }
        }
    }
}

/// Places a strip's pictures into rows of one height matching the Mac's `strip_tiles`.
private struct PictureStripLayout: Layout {
    static let unsized = CGSize(width: 320, height: 120)
    private static let gap: CGFloat = 8
    private static let tallest: CGFloat = 440
    private static let shortest: CGFloat = 140
    private static let wideRatio: CGFloat = 4 / 3

    let naturals: [CGSize]

    private struct Placement {
        let frames: [CGRect]
        let height: CGFloat
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = max(proposal.width ?? 320, 0)
        let placement = place(width: width)
        return CGSize(width: width, height: placement.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let placement = place(width: max(bounds.width, 0))
        for (index, subview) in subviews.enumerated() where index < placement.frames.count {
            let frame = placement.frames[index]
            subview.place(
                at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY),
                proposal: ProposedViewSize(width: frame.width, height: frame.height)
            )
        }
    }

    private func place(width: CGFloat) -> Placement {
        guard !naturals.isEmpty, width > 0 else { return Placement(frames: [], height: 0) }
        func shape(_ natural: CGSize) -> CGFloat { max(natural.width, 1) / max(natural.height, 1) }
        func lone(_ natural: CGSize) -> CGSize {
            let w = max(natural.width, 1)
            let h = max(natural.height, 1)
            let cap = shape(natural) >= Self.wideRatio ? CGFloat.infinity : Self.tallest
            let scale = min(width / w, cap / h, 1)
            return CGSize(width: w * scale, height: h * scale)
        }
        func spanning(_ row: [CGSize]) -> CGFloat {
            let gaps = Self.gap * CGFloat(max(row.count - 1, 0))
            let shapes = row.reduce(CGFloat(0)) { $0 + shape($1) }
            return max(width - gaps, 0) / max(shapes, 0.01)
        }
        func rowHeight(_ row: [CGSize]) -> CGFloat {
            let smallest = row.reduce(Self.tallest) { min($0, max($1.height, 1)) }
            return min(spanning(row), smallest)
        }

        var rows: [[CGSize]] = []
        for natural in naturals {
            if var last = rows.last, spanning(last + [natural]) >= Self.shortest {
                last.append(natural)
                rows[rows.count - 1] = last
            } else {
                rows.append([natural])
            }
        }

        var frames: [CGRect] = []
        frames.reserveCapacity(naturals.count)
        var top: CGFloat = 0
        for (rowIndex, row) in rows.enumerated() {
            if rowIndex > 0 { top += Self.gap }
            let sizes: [CGSize]
            if row.count == 1 {
                sizes = [lone(row[0])]
            } else {
                let height = rowHeight(row)
                sizes = row.map { CGSize(width: height * shape($0), height: height) }
            }
            let used = sizes.reduce(CGFloat(0)) { $0 + $1.width } + Self.gap * CGFloat(max(sizes.count - 1, 0))
            var left = max((width - used) / 2, 0)
            var rowTallest: CGFloat = 0
            for size in sizes {
                frames.append(CGRect(x: left, y: top, width: size.width, height: size.height))
                left += size.width + Self.gap
                rowTallest = max(rowTallest, size.height)
            }
            top += rowTallest
        }
        return Placement(frames: frames, height: top)
    }
}

/// Pictures already shrunk for the transcript, so scrolling back to one does not read and decode it again.
@MainActor
private enum PictureCache {
    static let shared: NSCache<NSString, UIImage> = {
        let cache = NSCache<NSString, UIImage>()
        cache.countLimit = 32
        return cache
    }()
}

/// Natural logical sizes kept after decoded bitmaps leave `PictureCache`, so scrolling back does not jump rows.
@MainActor
private enum PictureSizeCache {
    private static var sizes: [PictureSource: CGSize] = [:]

    static func size(for source: PictureSource) -> CGSize? { sizes[source] }

    static func record(_ size: CGSize, for source: PictureSource) {
        if sizes.count > 256, sizes[source] == nil { sizes.removeAll(keepingCapacity: true) }
        sizes[source] = size
    }
}

extension PictureSource {
    fileprivate var key: NSString {
        switch self {
        case .host(let path): "host:\(path)" as NSString
        case .web(let url): "web:\(url.absoluteString)" as NSString
        }
    }
}

/// Pictures from the web that answers show, kept on this phone once fetched.
private enum WebPictures {
    static func read(_ url: URL) async -> URL? {
        let name = SHA256.hash(data: Data(url.absoluteString.utf8)).prefix(12).map { String(format: "%02x", $0) }
            .joined()
        let file = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("web-pictures")
            .appendingPathComponent(name)
        if FileManager.default.fileExists(atPath: file.path) { return file }
        do {
            let (temporary, response) = try await URLSession.shared.download(from: url)
            guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else { return nil }
            try FileManager.default.createDirectory(
                at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? FileManager.default.removeItem(at: file)
            try FileManager.default.moveItem(at: temporary, to: file)
            return file
        } catch {
            return nil
        }
    }
}
