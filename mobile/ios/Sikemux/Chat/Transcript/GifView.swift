import CryptoKit
import ImageIO
import SwiftUI
import os

/// A GIF the agent sent, where it sent it, centred across the reply and credited as KLIPY asks.
struct GifView: View {
    @Environment(\.palette) private var palette
    let gif: GifRef
    @State private var frame: CGImage?
    @State private var failed = false

    /// The longest side a GIF is drawn at, as the Mac draws it.
    private static let side: CGFloat = 300

    private var size: CGSize {
        let width = CGFloat(max(gif.width, 1))
        let height = CGFloat(max(gif.height, 1))
        let scale = min(Self.side / max(width, height), 1)
        return CGSize(width: width * scale, height: height * scale)
    }

    var body: some View {
        VStack(spacing: 4) {
            ZStack {
                palette.raised
                if let frame {
                    Image(decorative: frame, scale: 1).resizable().scaledToFill()
                } else if failed {
                    Text(gif.title).font(Theme.ui(11)).foregroundStyle(palette.tertiary)
                        .lineLimit(2).multilineTextAlignment(.center).padding(12)
                }
            }
            .frame(width: size.width, height: size.height)
            .clipShape(RoundedRectangle(cornerRadius: Radius.row, style: .continuous))
            Text("Powered by KLIPY").font(Theme.ui(10)).foregroundStyle(palette.tertiary)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 6)
        .task(id: gif.url) { await play() }
    }

    /// Shows the GIF's frames as ImageIO times them, until the view leaves the screen.
    private func play() async {
        guard let file = await GifFiles.file(for: gif.url) else {
            failed = true
            return
        }
        for await image in GifFiles.frames(of: file) {
            frame = image
        }
    }
}

/// GIFs kept on disk by URL, so scrolling back to one or reopening a chat does not fetch it again.
private enum GifFiles {
    private static let maxBytes = 8 * 1024 * 1024

    static func file(for url: String) async -> URL? {
        guard url.hasPrefix("https://"), let remote = URL(string: url) else { return nil }
        let name = SHA256.hash(data: Data(url.utf8)).prefix(16).map { String(format: "%02x", $0) }.joined()
        let dir = URL.cachesDirectory.appending(path: "gifs", directoryHint: .isDirectory)
        let file = dir.appending(path: "\(name).gif")
        if FileManager.default.fileExists(atPath: file.path) { return file }
        var request = URLRequest(url: remote)
        request.timeoutInterval = 10
        guard let (data, response) = try? await URLSession.shared.data(for: request),
            (response as? HTTPURLResponse).map({ (200..<300).contains($0.statusCode) }) == true,
            !data.isEmpty, data.count <= maxBytes
        else { return nil }
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        guard (try? data.write(to: file, options: .atomic)) != nil else { return nil }
        return file
    }

    /// The GIF's frames, each when ImageIO says it is due; the stream ending stops the decoding.
    static func frames(of file: URL) -> AsyncStream<CGImage> {
        AsyncStream(bufferingPolicy: .bufferingNewest(1)) { continuation in
            let stopped = OSAllocatedUnfairLock(initialState: false)
            continuation.onTermination = { _ in stopped.withLock { $0 = true } }
            let status = CGAnimateImageAtURLWithBlock(file as CFURL, nil) { _, image, stop in
                if stopped.withLock({ $0 }) {
                    stop.pointee = true
                } else {
                    continuation.yield(image)
                }
            }
            if status != noErr {
                try? FileManager.default.removeItem(at: file)
                continuation.finish()
            }
        }
    }
}
