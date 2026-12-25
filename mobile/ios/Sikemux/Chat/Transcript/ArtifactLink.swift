import Foundation

/// A link in an answer to an artifact on the chat's host, which the phone opens itself.
enum ArtifactLink {
    static let mark = "IconPresentation"
    private static let prefix = "sikemux://artifact/"

    static func url(_ raw: String) -> URL? {
        guard let url = URL(string: raw), page(url) != nil else { return nil }
        return url
    }

    /// The artifact the link names, without the ask or place that may follow it.
    static func page(_ url: URL) -> String? {
        let raw = url.absoluteString
        guard raw.hasPrefix(prefix) else { return nil }
        let id = raw.dropFirst(prefix.count).prefix { $0 != "?" && $0 != "#" }
        guard id.utf8.count == 32, id.allSatisfy({ $0.isASCII && $0.isHexDigit }) else { return nil }
        return String(id)
    }
}
