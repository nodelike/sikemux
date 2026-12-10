import CryptoKit
import SwiftUI
import UIKit

/// Where a markdown picture comes from: a file on the host, or the web.
enum PictureSource: Hashable {
    case host(String)
    case web(URL)

    init?(_ image: MdElement.Img) {
        let raw = image.dark ?? image.src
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

/// A run of a paragraph: words, or a picture the phone can draw on a line of its own, as the Mac draws it.
enum ParagraphPiece {
    case words([MdNode])
    case picture(MdElement.Img, PictureSource)
}

/// The paragraph cut around its pictures, or nil when it has none to draw.
func paragraphPieces(_ nodes: [MdNode]) -> [ParagraphPiece]? {
    guard nodes.contains(where: { if case .element(.img) = $0 { true } else { false } }) else { return nil }
    var pieces: [ParagraphPiece] = []
    var pictures = false
    for node in nodes {
        if case .element(.img(let image)) = node, let source = PictureSource(image) {
            pieces.append(.picture(image, source))
            pictures = true
        } else if case .words(var run) = pieces.last {
            run.append(node)
            pieces[pieces.count - 1] = .words(run)
        } else {
            pieces.append(.words([node]))
        }
    }
    return pictures ? pieces : nil
}

/// Words with the pictures between them stacked as blocks. One `inline` sets every run in order, so the find bar's
/// count carries on across the pictures.
struct PictureParagraph: View {
    let pieces: [ParagraphPiece]
    let inline: Inline
    let style: ProseStyle
    var fading: Fading = []

    private enum Drawn {
        case words(AttributedString)
        case picture(MdElement.Img, PictureSource)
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
            case .picture(let image, let source):
                return .picture(image, source)
            }
        }
        VStack(alignment: .leading, spacing: 10) {
            ForEach(drawn.indices, id: \.self) { index in
                switch drawn[index] {
                case .words(let text): Prose(text: text, style: style)
                case .picture(let image, let source): MarkdownPicture(image: image, source: source)
                case .nothing: EmptyView()
                }
            }
        }
    }
}

/// A picture an answer's markdown shows, fitted to the column and opened full screen on a tap; its file, still
/// tappable, when the phone cannot get it.
struct MarkdownPicture: View {
    @Environment(\.palette) private var palette
    @Environment(\.displayScale) private var scale
    @Environment(\.openURL) private var openURL
    @Environment(TranscriptContext.self) private var context: TranscriptContext?
    let image: MdElement.Img
    let source: PictureSource
    @State private var loaded: UIImage?
    @State private var failed = false

    /// Tall portrait shots stop at this height, so the answer around them stays in view.
    private static let tallest: CGFloat = 420
    private nonisolated static let pixels: CGFloat = 1600
    private static let cornerRadius: CGFloat = 10

    private var name: String { image.alt.isEmpty ? source.name : image.alt }

    var body: some View {
        Group {
            if let loaded {
                let ratio = loaded.size.width / max(loaded.size.height, 1)
                Button(action: open) {
                    Image(uiImage: loaded)
                        .resizable()
                        .scaledToFit()
                        .clipShape(RoundedRectangle(cornerRadius: Self.cornerRadius))
                        .overlay(
                            RoundedRectangle(cornerRadius: Self.cornerRadius).strokeBorder(palette.border, lineWidth: 1)
                        )
                        .frame(maxWidth: min(loaded.size.width / max(scale, 2), Self.tallest * ratio))
                }
                .buttonStyle(.plain)
                .frame(maxWidth: .infinity)
                .accessibilityLabel("\(name), open")
            } else if failed {
                Button(action: open) { ResourceChip(name: name, image: true) }
                    .buttonStyle(.plain)
                    .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                RoundedRectangle(cornerRadius: Self.cornerRadius)
                    .fill(palette.raised)
                    .overlay(
                        RoundedRectangle(cornerRadius: Self.cornerRadius).strokeBorder(palette.border, lineWidth: 1)
                    )
                    .overlay { ProgressView().controlSize(.small).tint(palette.inkDim) }
                    .aspectRatio(placeholderRatio, contentMode: .fit)
                    .frame(maxWidth: Self.tallest * placeholderRatio)
                    .frame(maxWidth: .infinity)
                    .accessibilityLabel("\(name), loading")
            }
        }
        .padding(.vertical, 4)
        .task(id: source) { await load() }
    }

    private var placeholderRatio: CGFloat {
        guard let width = image.width, let height = image.height, width > 0, height > 0 else { return 16 / 10 }
        return CGFloat(width) / CGFloat(height)
    }

    private func load() async {
        if let cached = PictureCache.shared.object(forKey: source.key) {
            loaded = cached
            return
        }
        let file: URL?
        switch source {
        case .host(let path):
            guard let core = context?.core else {
                failed = true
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
            return
        }
        PictureCache.shared.setObject(picture, forKey: source.key)
        failed = false
        loaded = picture
    }

    private func open() {
        switch source {
        case .host(let path):
            guard let context, let core = context.core else { return }
            context.showHostImage(core: core, path: path)
        case .web(let url):
            if let loaded, let context {
                context.showImage(loaded, name)
            } else {
                openURL(url)
            }
        }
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
