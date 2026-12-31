import CryptoKit
import Foundation

/// Canonical identifier for a Sikemux accounts server plane.
/// Cloud is always `"cloud"`; self-hosted servers derive `"srv_<16-hex-sha256(canonical_origin)>"`.
struct ServerId: Hashable, Codable, Sendable, RawRepresentable, CustomStringConvertible {
    static let cloudValue = "cloud"
    static let cloudOrigin = "https://api.sikemux.com"
    static let cloud = ServerId(rawValue: cloudValue)
    static let cloudWebOrigins: Set<String> = [
        "https://app.sikemux.com",
        "https://sikemux.com",
        "https://www.sikemux.com",
        cloudOrigin,
    ]

    private static let loopbackHosts: Set<String> = ["127.0.0.1", "localhost", "::1", "[::1]", "10.0.2.2"]

    let rawValue: String

    init(rawValue: String) {
        self.rawValue = rawValue
    }

    var isCloud: Bool { rawValue == Self.cloudValue }
    var description: String { rawValue }

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        rawValue = try container.decode(String.self)
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }

    /// Canonicalizes a Sikemux server origin to lowercase `scheme://host[:port]` with default ports
    /// and trailing slashes removed. Rejects non-HTTPS (except loopback), port 0, credentials, paths,
    /// queries, fragments, and control characters.
    static func canonicalOrigin(_ raw: String) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
            !DeepLinkValidation.hasControlChars(trimmed),
            let components = URLComponents(string: trimmed)
        else { return nil }
        guard let scheme = components.scheme?.lowercased(),
            let rawHost = components.host?.lowercased(),
            !rawHost.isEmpty
        else { return nil }
        guard isAllowedScheme(scheme, host: rawHost) else { return nil }
        guard components.user == nil, components.password == nil else { return nil }
        guard components.path.isEmpty || components.path == "/" else { return nil }
        guard components.query == nil, components.fragment == nil else { return nil }

        let host = rawHost.contains(":") && !rawHost.hasPrefix("[") ? "[\(rawHost)]" : rawHost
        if let port = components.port {
            guard port > 0 else { return nil }
            let isDefault = (scheme == "https" && port == 443) || (scheme == "http" && port == 80)
            if !isDefault {
                return "\(scheme)://\(host):\(port)"
            }
        }
        return "\(scheme)://\(host)"
    }

    static func fromOrigin(_ rawOrigin: String, defaultCloudOrigin: String = cloudOrigin) -> ServerId? {
        guard let canonical = canonicalOrigin(rawOrigin) else { return nil }
        let defaultCanonical = canonicalOrigin(defaultCloudOrigin)
        if canonical == cloudOrigin || (defaultCanonical != nil && canonical == defaultCanonical) {
            return .cloud
        }
        let digest = SHA256.hash(data: Data(canonical.utf8))
        let hex = digest.prefix(8).map { String(format: "%02x", $0) }.joined()
        return ServerId(rawValue: "srv_\(hex)")
    }

    /// The address as people read it: no scheme, and the port only when it has one of its own.
    static func host(of origin: String) -> String {
        guard let url = URL(string: origin), let host = url.host() else { return origin }
        return url.port.map { "\(host):\($0)" } ?? host
    }

    private static func isAllowedScheme(_ scheme: String, host: String) -> Bool {
        switch scheme {
        case "https": true
        case "http": loopbackHosts.contains(host)
        default: false
        }
    }
}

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

struct ServerInvite: Equatable, Sendable {
    let origin: String
    let serverId: ServerId
    let suggestedName: String?
}

enum ServerInviteLink {
    private static let allowedSchemes: Set<String> = DeepLinkValidation.allowedCustomSchemes

    /// Parses `sikemux://server?url=<encoded-https-url>[&name=<label>]` and `https://<origin>/server[?url=...&name=...]`,
    /// validating the target origin and rejecting unsafe schemes, credentials, and malformed paths.
    static func parse(_ raw: String, defaultCloudOrigin: String = ServerId.cloudOrigin) -> ServerInvite? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
            !DeepLinkValidation.hasControlChars(trimmed),
            let url = URL(string: trimmed)
        else { return nil }
        return parse(url, defaultCloudOrigin: defaultCloudOrigin)
    }

    static func parse(_ url: URL, defaultCloudOrigin: String = ServerId.cloudOrigin) -> ServerInvite? {
        guard !DeepLinkValidation.hasControlChars(url.absoluteString),
            let components = URLComponents(url: url, resolvingAgainstBaseURL: false),
            components.user == nil,
            components.password == nil,
            let scheme = components.scheme?.lowercased()
        else { return nil }
        let items = components.queryItems ?? []

        let targetOrigin: String
        if scheme == "https" {
            guard let pageOrigin = DeepLinkValidation.extractHttpsOrigin(components),
                let segments = DeepLinkValidation.safePathSegments(components),
                segments.count == 1,
                segments[0].lowercased() == "server"
            else { return nil }
            if let explicitItem = items.first(where: { $0.name == "url" }) {
                guard let rawTarget = explicitItem.value?.trimmingCharacters(in: .whitespacesAndNewlines),
                    !rawTarget.isEmpty,
                    !DeepLinkValidation.hasControlChars(rawTarget),
                    let canonical = ServerId.canonicalOrigin(rawTarget)
                else { return nil }
                targetOrigin = canonical
            } else {
                guard !ServerId.cloudWebOrigins.contains(pageOrigin) else { return nil }
                targetOrigin = pageOrigin
            }
        } else {
            guard allowedSchemes.contains(scheme),
                components.host?.lowercased() == "server",
                let rawTarget = items.first(where: { $0.name == "url" })?.value?
                    .trimmingCharacters(in: .whitespacesAndNewlines),
                !rawTarget.isEmpty,
                !DeepLinkValidation.hasControlChars(rawTarget),
                let canonical = ServerId.canonicalOrigin(rawTarget)
            else { return nil }
            targetOrigin = canonical
        }

        guard let serverId = ServerId.fromOrigin(targetOrigin, defaultCloudOrigin: defaultCloudOrigin) else {
            return nil
        }
        let rawName = items.first(where: { $0.name == "name" })?.value
        if let rawName, DeepLinkValidation.hasControlChars(rawName) { return nil }
        let name = rawName?.trimmingCharacters(in: .whitespacesAndNewlines)
        return ServerInvite(
            origin: targetOrigin,
            serverId: serverId,
            suggestedName: name?.isEmpty == false ? name : nil
        )
    }

    /// Extracts and validates an optional `?server=<origin>` query parameter from any deep link.
    static func extractServerOrigin(from url: URL) -> String? {
        guard let components = URLComponents(url: url, resolvingAgainstBaseURL: false),
            let raw = components.queryItems?.first(where: { $0.name == "server" })?.value?
                .trimmingCharacters(in: .whitespacesAndNewlines),
            !raw.isEmpty
        else { return nil }
        return ServerId.canonicalOrigin(raw)
    }
}

struct OrgJoinInvite: Equatable, Sendable {
    let token: String
    /// Canonical origin of the target self-hosted server, or `nil` for Sikemux Cloud.
    let serverOrigin: String?
    let serverId: ServerId

    /// Server origin sent in `JoinOrgParams.server` so cores whose `primary()` is self-hosted
    /// route Cloud invites strictly to Sikemux Cloud.
    func rpcServerOrigin(targetServerId: ServerId? = nil) -> String? {
        let resolved = targetServerId ?? serverId
        return resolved.isCloud ? ServerId.cloudOrigin : serverOrigin
    }
}

enum OrgJoinLinkResult: Equatable, Sendable {
    case valid(OrgJoinInvite)
    case invalidServer
    case invalidToken
}

enum OrgJoinLink {
    private static let allowedSchemes: Set<String> = DeepLinkValidation.allowedCustomSchemes
    private static let tokenLength = 43

    /// Parses `sikemux://join[?server=<encoded-origin>]#<token>` and `https://<origin>/join[#<token>|?token=<token>]`.
    /// Returns `nil` when `url` is not a join link; returns `.invalidServer` whenever `?server=` is
    /// present but malformed/insecure/conflicting so a self-hosted invite never silently falls back to Cloud.
    static func parse(_ raw: String, defaultCloudOrigin: String = ServerId.cloudOrigin) -> OrgJoinLinkResult? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
            !DeepLinkValidation.hasControlChars(trimmed),
            let url = URL(string: trimmed)
        else { return nil }
        return parse(url, defaultCloudOrigin: defaultCloudOrigin)
    }

    static func parse(_ url: URL, defaultCloudOrigin: String = ServerId.cloudOrigin) -> OrgJoinLinkResult? {
        guard !DeepLinkValidation.hasControlChars(url.absoluteString),
            let components = URLComponents(url: url, resolvingAgainstBaseURL: false),
            components.user == nil,
            components.password == nil,
            let scheme = components.scheme?.lowercased()
        else { return nil }

        let implicitOrigin: String?
        if scheme == "https" {
            guard let pageOrigin = DeepLinkValidation.extractHttpsOrigin(components),
                let segments = DeepLinkValidation.safePathSegments(components),
                segments.count == 1,
                segments[0].lowercased() == "join"
            else { return nil }
            implicitOrigin = pageOrigin
        } else {
            guard allowedSchemes.contains(scheme), components.host?.lowercased() == "join" else { return nil }
            implicitOrigin = nil
        }

        let items = components.queryItems ?? []
        let effectiveOrigin: String?
        switch DeepLinkValidation.parseOptionalServerOrigin(items) {
        case .invalid: return .invalidServer
        case .valid(let explicit): effectiveOrigin = explicit
        case .absent: effectiveOrigin = implicitOrigin
        }

        let fragmentToken = components.fragment
        let queryToken = items.first(where: { $0.name == "token" })?.value
        let candidate = (fragmentToken?.isEmpty == false ? fragmentToken : nil) ?? queryToken
        guard let token = candidate, isValidInviteToken(token) else { return .invalidToken }

        let serverId: ServerId
        let serverOrigin: String?
        if let effectiveOrigin, !ServerId.cloudWebOrigins.contains(effectiveOrigin) {
            guard let resolved = ServerId.fromOrigin(effectiveOrigin, defaultCloudOrigin: defaultCloudOrigin) else {
                return .invalidServer
            }
            serverId = resolved
            serverOrigin = resolved.isCloud ? nil : effectiveOrigin
        } else {
            serverId = .cloud
            serverOrigin = nil
        }

        return .valid(OrgJoinInvite(token: token, serverOrigin: serverOrigin, serverId: serverId))
    }

    static func isValidInviteToken(_ token: String) -> Bool {
        guard token.utf8.count == tokenLength else { return false }
        return token.utf8.allSatisfy { byte in
            (byte >= 0x30 && byte <= 0x39)
                || (byte >= 0x41 && byte <= 0x5A)
                || (byte >= 0x61 && byte <= 0x7A)
                || byte == 0x2D
                || byte == 0x5F
        }
    }
}
