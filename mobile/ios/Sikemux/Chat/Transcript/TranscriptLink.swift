import Foundation

/// Links the transcript opens itself rather than handing to the system: files on the host.
enum TranscriptLink {
    static let fileScheme = "sikemux-file"

    /// A link to the host's file `raw`. A picture is the one kind of file the phone opens, so any other links only
    /// where a tap has its whole path to show, as a file's chip does.
    static func file(_ raw: String, shown: Bool = false) -> URL? {
        guard shown || HostFiles.imagePath(raw) != nil else { return nil }
        var parts = URLComponents()
        parts.scheme = fileScheme
        parts.host = "open"
        parts.queryItems = [URLQueryItem(name: "path", value: raw)]
        return parts.url
    }

    static func filePath(_ url: URL) -> String? {
        guard url.scheme == fileScheme else { return nil }
        return URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == "path" }?.value
    }

    /// A link the phone opens: the web links the Mac would open, and mail.
    static func openable(_ raw: String) -> URL? {
        guard let url = URL(string: raw), let scheme = url.scheme?.lowercased() else { return nil }
        if scheme == "mailto" { return url }
        guard scheme == "http" || scheme == "https", url.user == nil, url.password == nil, url.host != nil else {
            return nil
        }
        return url
    }
}
