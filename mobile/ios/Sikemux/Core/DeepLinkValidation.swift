import Foundation

enum DeepLinkValidation {
    static let allowedCustomSchemes: Set<String> = ["sikemux", "sikemux-dev"]

    enum OptionalServerOrigin: Equatable, Sendable {
        case absent
        case valid(String)
        case invalid
    }

    static func hasControlChars(_ text: String) -> Bool {
        text.unicodeScalars.contains { $0.value < 0x20 || $0.value == 0x7F }
    }

    static func extractHttpsOrigin(_ components: URLComponents) -> String? {
        guard components.scheme?.lowercased() == "https",
            components.user == nil,
            components.password == nil,
            let rawHost = components.host,
            !rawHost.isEmpty
        else { return nil }
        if let port = components.port, port <= 0 { return nil }
        let host = rawHost.contains(":") && !rawHost.hasPrefix("[") ? "[\(rawHost)]" : rawHost
        let originRaw = components.port.map { "https://\(host):\($0)" } ?? "https://\(host)"
        return ServerId.canonicalOrigin(originRaw)
    }

    static func safePathSegments(_ components: URLComponents) -> [String]? {
        let rawPath = components.percentEncodedPath
        if rawPath.isEmpty || rawPath == "/" { return [] }
        guard !rawPath.contains("//") else { return nil }
        var body = rawPath
        if body.hasPrefix("/") { body.removeFirst() }
        if body.hasSuffix("/") { body.removeLast() }
        if body.isEmpty { return [] }
        var segments: [String] = []
        for raw in body.split(separator: "/", omittingEmptySubsequences: false) {
            if raw.isEmpty || raw == "." || raw == ".." { return nil }
            guard let decoded = String(raw).removingPercentEncoding else { return nil }
            let trimmed = decoded.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty || decoded == "." || decoded == ".." { return nil }
            if decoded.contains("/") || decoded.contains("\\") || hasControlChars(decoded) { return nil }
            segments.append(decoded)
        }
        return segments
    }

    static func parseOptionalServerOrigin(_ items: [URLQueryItem]) -> OptionalServerOrigin {
        var found: String?
        for item in items where item.name == "server" {
            guard let rawValue = item.value,
                !hasControlChars(rawValue)
            else { return .invalid }
            let raw = rawValue.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !raw.isEmpty, let canonical = ServerId.canonicalOrigin(raw) else { return .invalid }
            if let existing = found, existing != canonical { return .invalid }
            found = canonical
        }
        if let found { return .valid(found) }
        return .absent
    }

    static func isValidShareId(_ id: String) -> Bool {
        let count = id.utf8.count
        guard count >= 1, count <= 128 else { return false }
        return id.utf8.allSatisfy { byte in
            (byte >= 0x30 && byte <= 0x39)
                || (byte >= 0x41 && byte <= 0x5A)
                || (byte >= 0x61 && byte <= 0x7A)
                || byte == 0x2D
                || byte == 0x5F
        }
    }

    static func normalizeHostSignInCode(_ raw: String) -> String? {
        guard !hasControlChars(raw) else { return nil }
        let normalized = raw.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        let bytes = Array(normalized.utf8)
        let isAlnum: (UInt8) -> Bool = { byte in
            (byte >= 0x30 && byte <= 0x39) || (byte >= 0x41 && byte <= 0x5A)
        }
        if bytes.count == 8 {
            return bytes.allSatisfy(isAlnum) ? normalized : nil
        }
        if bytes.count == 9, bytes[4] == 0x2D {
            let valid = bytes[0..<4].allSatisfy(isAlnum) && bytes[5..<9].allSatisfy(isAlnum)
            return valid ? normalized : nil
        }
        return nil
    }
}

struct ServerPlaneDescriptor: Equatable, Sendable {
    let serverId: ServerId
    let appOrigin: String?
}

enum ServerOriginMatcher {
    /// Matches an explicit origin strictly against registered servers (by `serverId`, `appOrigin`, or Cloud web
    /// origins). Returns `nil` when unregistered so callers fail closed instead of falling back to another plane.
    static func matchExplicitOrigin(
        _ origin: String,
        planes: [ServerPlaneDescriptor],
        defaultCloudOrigin: String = ServerId.cloudOrigin
    ) -> ServerId? {
        guard let canonical = ServerId.canonicalOrigin(origin) else { return nil }
        if let serverId = ServerId.fromOrigin(canonical, defaultCloudOrigin: defaultCloudOrigin),
            planes.contains(where: { $0.serverId == serverId })
        {
            return serverId
        }
        if let matched = planes.first(where: { plane in
            plane.appOrigin.flatMap(ServerId.canonicalOrigin) == canonical
        }) {
            return matched.serverId
        }
        if ServerId.cloudWebOrigins.contains(canonical), planes.contains(where: { $0.serverId.isCloud }) {
            return .cloud
        }
        return nil
    }
}

enum HostSignInCopy {
    static func elsewhere(isCloud: Bool, origin: String, appOrigin: String?) -> String {
        let fallback = isCloud ? "https://app.sikemux.com" : origin
        let canonical = appOrigin.flatMap(ServerId.canonicalOrigin) ?? ServerId.canonicalOrigin(fallback) ?? fallback
        let host = ServerId.host(of: canonical)
        return String(localized: "Add it at \(host)/host.")
    }

    static func unregisteredServerProblem(for serverOrigin: String?) -> String {
        let label = serverOrigin.map(ServerId.host(of:)) ?? "this server"
        return String(localized: "Server \(label) is not added on this phone. Add it in Servers first.")
    }
}
