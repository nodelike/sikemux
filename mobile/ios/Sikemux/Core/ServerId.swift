import CryptoKit
import Foundation

/// Canonical identifier for a Sikemux accounts server plane.
/// Cloud is always `"cloud"`; self-hosted servers derive `"srv_<16-hex-sha256(canonical_origin)>"`.
struct ServerId: Hashable, Codable, Sendable, RawRepresentable, CustomStringConvertible {
    static let cloudValue = "cloud"
    static let cloudOrigin = "https://api.sikemux.com"
    static let cloud = ServerId(rawValue: cloudValue)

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
    /// and trailing slashes removed. Rejects non-HTTPS (except loopback), credentials, paths, queries,
    /// and fragments.
    static func canonicalOrigin(_ raw: String) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, let components = URLComponents(string: trimmed) else { return nil }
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

struct ServerInvite: Equatable, Sendable {
    let origin: String
    let serverId: ServerId
    let suggestedName: String?
}

enum ServerInviteLink {
    private static let allowedSchemes: Set<String> = ["sikemux", "sikemux-dev"]

    /// Parses `sikemux://server?url=<encoded-https-url>[&name=<label>]`, validating the target origin
    /// and rejecting unsafe schemes (`javascript:`, `file:`, non-loopback `http:`, embedded credentials).
    static func parse(_ raw: String, defaultCloudOrigin: String = ServerId.cloudOrigin) -> ServerInvite? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, let url = URL(string: trimmed) else { return nil }
        return parse(url, defaultCloudOrigin: defaultCloudOrigin)
    }

    static func parse(_ url: URL, defaultCloudOrigin: String = ServerId.cloudOrigin) -> ServerInvite? {
        guard let scheme = url.scheme?.lowercased(), allowedSchemes.contains(scheme) else { return nil }
        guard url.host?.lowercased() == "server" else { return nil }
        guard let components = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        let items = components.queryItems ?? []
        guard
            let rawTarget = items.first(where: { $0.name == "url" })?.value?.trimmingCharacters(
                in: .whitespacesAndNewlines),
            !rawTarget.isEmpty,
            let canonical = ServerId.canonicalOrigin(rawTarget),
            let serverId = ServerId.fromOrigin(canonical, defaultCloudOrigin: defaultCloudOrigin)
        else { return nil }
        let name = items.first(where: { $0.name == "name" })?.value?.trimmingCharacters(in: .whitespacesAndNewlines)
        return ServerInvite(
            origin: canonical,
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
    private static let allowedSchemes: Set<String> = ["sikemux", "sikemux-dev"]
    private static let tokenLength = 43

    /// Parses `sikemux://join[?server=<encoded-origin>]#<token>` (or `?token=<token>`).
    /// Returns `nil` when `url` is not a join link; returns `.invalidServer` whenever `?server=` is
    /// present but malformed/insecure/conflicting so a self-hosted invite never silently falls back to Cloud.
    static func parse(_ raw: String, defaultCloudOrigin: String = ServerId.cloudOrigin) -> OrgJoinLinkResult? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, let url = URL(string: trimmed) else { return nil }
        return parse(url, defaultCloudOrigin: defaultCloudOrigin)
    }

    static func parse(_ url: URL, defaultCloudOrigin: String = ServerId.cloudOrigin) -> OrgJoinLinkResult? {
        guard let scheme = url.scheme?.lowercased(), allowedSchemes.contains(scheme) else { return nil }
        guard url.host?.lowercased() == "join" else { return nil }
        guard let components = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return .invalidToken }

        let items = components.queryItems ?? []
        var canonicalServer: String?
        for item in items where item.name == "server" {
            guard let raw = item.value?.trimmingCharacters(in: .whitespacesAndNewlines),
                !raw.isEmpty,
                let canonical = ServerId.canonicalOrigin(raw)
            else { return .invalidServer }
            if let existing = canonicalServer, existing != canonical {
                return .invalidServer
            }
            canonicalServer = canonical
        }

        let fragmentToken = components.fragment
        let queryToken = items.first(where: { $0.name == "token" })?.value
        let candidate = (fragmentToken?.isEmpty == false ? fragmentToken : nil) ?? queryToken
        guard let token = candidate, isValidInviteToken(token) else { return .invalidToken }

        let serverId: ServerId
        let serverOrigin: String?
        if let canonicalServer {
            guard let resolved = ServerId.fromOrigin(canonicalServer, defaultCloudOrigin: defaultCloudOrigin) else {
                return .invalidServer
            }
            serverId = resolved
            serverOrigin = resolved.isCloud ? nil : canonicalServer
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
