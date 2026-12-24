import Foundation

enum AuthMode: String, Codable, Hashable, Sendable {
    case clerk
    case oidc
    case unknown

    init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = AuthMode(rawValue: raw) ?? .unknown
    }
}

enum OidcProviderKind: String, Codable, Hashable, Sendable {
    case microsoft
    case google
    case okta
    case awsIdc = "aws_idc"
    case keycloak
    case oidc
    case unknown

    init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = OidcProviderKind(rawValue: raw) ?? .unknown
    }
}

enum PushMode: String, Codable, Hashable, Sendable {
    case cloud
    case none
    case blindProxy = "blind_proxy"
    case unknown

    init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = PushMode(rawValue: raw) ?? .unknown
    }
}

struct ClerkAuthConfig: Codable, Hashable, Sendable {
    var issuer: String
    var frontendApi: String?
    var publishableKey: String?
    var signInUrl: String?
    var signUpUrl: String?
    var macClientId: String
    var authorizeUrl: String
    var macAuthorizeUrl: String?
    var scopes: [String]

    init(
        issuer: String = "",
        frontendApi: String? = nil,
        publishableKey: String? = nil,
        signInUrl: String? = nil,
        signUpUrl: String? = nil,
        macClientId: String = "",
        authorizeUrl: String = "",
        macAuthorizeUrl: String? = nil,
        scopes: [String] = []
    ) {
        self.issuer = issuer
        self.frontendApi = frontendApi
        self.publishableKey = publishableKey
        self.signInUrl = signInUrl
        self.signUpUrl = signUpUrl
        self.macClientId = macClientId
        self.authorizeUrl = authorizeUrl
        self.macAuthorizeUrl = macAuthorizeUrl
        self.scopes = scopes
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        issuer = try c.decodeIfPresent(String.self, forKey: .issuer) ?? ""
        frontendApi = try c.decodeIfPresent(String.self, forKey: .frontendApi)
        publishableKey = try c.decodeIfPresent(String.self, forKey: .publishableKey)
        signInUrl = try c.decodeIfPresent(String.self, forKey: .signInUrl)
        signUpUrl = try c.decodeIfPresent(String.self, forKey: .signUpUrl)
        macClientId = try c.decodeIfPresent(String.self, forKey: .macClientId) ?? ""
        authorizeUrl = try c.decodeIfPresent(String.self, forKey: .authorizeUrl) ?? ""
        macAuthorizeUrl = try c.decodeIfPresent(String.self, forKey: .macAuthorizeUrl)
        scopes = try c.decodeIfPresent([String].self, forKey: .scopes) ?? []
    }
}

struct OidcAuthConfig: Codable, Hashable, Sendable {
    var providerKind: OidcProviderKind
    var label: String
    var icon: String
    var issuer: String
    var clientId: String
    var authorizationEndpoint: String?
    var tokenEndpoint: String?
    var scopes: [String]
    var authorizeUrl: String
    var exchangeUrl: String?
    var macExchangeUrl: String?
    var mobileExchangeUrl: String?
    var refreshUrl: String?
    var logoutUrl: String?
    var pkceRequired: Bool

    init(
        providerKind: OidcProviderKind = .oidc,
        label: String = "SSO",
        icon: String = "sso",
        issuer: String = "",
        clientId: String = "",
        authorizationEndpoint: String? = nil,
        tokenEndpoint: String? = nil,
        scopes: [String] = ["openid", "profile", "email"],
        authorizeUrl: String = "/v1/auth/oidc/start",
        exchangeUrl: String? = nil,
        macExchangeUrl: String? = nil,
        mobileExchangeUrl: String? = nil,
        refreshUrl: String? = nil,
        logoutUrl: String? = nil,
        pkceRequired: Bool = true
    ) {
        self.providerKind = providerKind
        self.label = label
        self.icon = icon
        self.issuer = issuer
        self.clientId = clientId
        self.authorizationEndpoint = authorizationEndpoint
        self.tokenEndpoint = tokenEndpoint
        self.scopes = scopes
        self.authorizeUrl = authorizeUrl
        self.exchangeUrl = exchangeUrl
        self.macExchangeUrl = macExchangeUrl
        self.mobileExchangeUrl = mobileExchangeUrl
        self.refreshUrl = refreshUrl
        self.logoutUrl = logoutUrl
        self.pkceRequired = pkceRequired
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        providerKind = try c.decodeIfPresent(OidcProviderKind.self, forKey: .providerKind) ?? .oidc
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? "SSO"
        icon = try c.decodeIfPresent(String.self, forKey: .icon) ?? "sso"
        issuer = try c.decodeIfPresent(String.self, forKey: .issuer) ?? ""
        clientId = try c.decodeIfPresent(String.self, forKey: .clientId) ?? ""
        authorizationEndpoint = try c.decodeIfPresent(String.self, forKey: .authorizationEndpoint)
        tokenEndpoint = try c.decodeIfPresent(String.self, forKey: .tokenEndpoint)
        scopes = try c.decodeIfPresent([String].self, forKey: .scopes) ?? ["openid", "profile", "email"]
        authorizeUrl = try c.decodeIfPresent(String.self, forKey: .authorizeUrl) ?? "/v1/auth/oidc/start"
        exchangeUrl = try c.decodeIfPresent(String.self, forKey: .exchangeUrl)
        macExchangeUrl = try c.decodeIfPresent(String.self, forKey: .macExchangeUrl)
        mobileExchangeUrl = try c.decodeIfPresent(String.self, forKey: .mobileExchangeUrl)
        refreshUrl = try c.decodeIfPresent(String.self, forKey: .refreshUrl)
        logoutUrl = try c.decodeIfPresent(String.self, forKey: .logoutUrl)
        pkceRequired = try c.decodeIfPresent(Bool.self, forKey: .pkceRequired) ?? true
    }

    func resolvedAuthorizeUrl(apiOrigin: String) -> String {
        resolveEndpointUrl(authorizeUrl, apiOrigin: apiOrigin, defaultPath: "/v1/auth/oidc/start")
    }

    func resolvedAuthorizeUrl(apiOrigin: URL) -> URL? {
        URL(string: resolvedAuthorizeUrl(apiOrigin: apiOrigin.absoluteString))
    }

    func resolvedMobileExchangeUrl(apiOrigin: String) -> String {
        resolveEndpointUrl(mobileExchangeUrl, apiOrigin: apiOrigin, defaultPath: "/v1/auth/oidc/mobile/exchange")
    }

    func resolvedMobileExchangeUrl(apiOrigin: URL) -> URL? {
        URL(string: resolvedMobileExchangeUrl(apiOrigin: apiOrigin.absoluteString))
    }

    func resolvedRefreshUrl(apiOrigin: String) -> String {
        resolveEndpointUrl(refreshUrl, apiOrigin: apiOrigin, defaultPath: "/v1/auth/oidc/refresh")
    }

    func resolvedRefreshUrl(apiOrigin: URL) -> URL? {
        URL(string: resolvedRefreshUrl(apiOrigin: apiOrigin.absoluteString))
    }

    func resolvedLogoutUrl(apiOrigin: String) -> String {
        resolveEndpointUrl(logoutUrl, apiOrigin: apiOrigin, defaultPath: "/v1/auth/oidc/logout")
    }

    func resolvedLogoutUrl(apiOrigin: URL) -> URL? {
        URL(string: resolvedLogoutUrl(apiOrigin: apiOrigin.absoluteString))
    }
}

struct PushConfig: Codable, Hashable, Sendable {
    var mode: PushMode
    var relayAllowed: Bool

    var enabled: Bool { mode != .none }

    init(mode: PushMode = .cloud, relayAllowed: Bool = true) {
        self.mode = mode
        self.relayAllowed = relayAllowed
    }
}

struct AuthRelay: Codable, Hashable, Sendable {
    var url: String
    var region: String
    var quicPort: Int?

    init(url: String, region: String = "default", quicPort: Int? = nil) {
        self.url = url
        self.region = region
        self.quicPort = quicPort
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        url = try c.decode(String.self, forKey: .url)
        region = try c.decodeIfPresent(String.self, forKey: .region) ?? "default"
        quicPort = try c.decodeIfPresent(Int.self, forKey: .quicPort)
    }
}

struct AuthNetworkConfig: Codable, Hashable, Sendable {
    var relays: [AuthRelay]

    init(relays: [AuthRelay] = []) {
        self.relays = relays
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        relays = try c.decodeIfPresent([AuthRelay].self, forKey: .relays) ?? []
    }
}

/// Public authentication discovery payload returned by `GET /v1/auth/config`, matching `server/protocol/schema/auth.json`.
struct AuthConfig: Codable, Hashable, Sendable {
    var schemaVersion: Int
    var serverName: String?
    var iconUrl: String?
    var provider: AuthMode
    var authMode: AuthMode?
    var apiOrigin: String?
    var appOrigin: String?
    var allowedDomains: [String]
    var clerk: ClerkAuthConfig?
    var oidc: OidcAuthConfig?
    var network: AuthNetworkConfig?
    var push: PushConfig?
    var features: [String]
    var policyPublicKey: String?
    var policyKeyId: String?

    init(
        schemaVersion: Int = 1,
        serverName: String? = nil,
        iconUrl: String? = nil,
        provider: AuthMode = .clerk,
        authMode: AuthMode? = nil,
        apiOrigin: String? = nil,
        appOrigin: String? = nil,
        allowedDomains: [String] = [],
        clerk: ClerkAuthConfig? = nil,
        oidc: OidcAuthConfig? = nil,
        network: AuthNetworkConfig? = nil,
        push: PushConfig? = nil,
        features: [String] = [],
        policyPublicKey: String? = nil,
        policyKeyId: String? = nil
    ) {
        self.schemaVersion = schemaVersion
        self.serverName = serverName
        self.iconUrl = iconUrl
        self.provider = provider
        self.authMode = authMode
        self.apiOrigin = apiOrigin
        self.appOrigin = appOrigin
        self.allowedDomains = allowedDomains
        self.clerk = clerk
        self.oidc = oidc
        self.network = network
        self.push = push
        self.features = features
        self.policyPublicKey = policyPublicKey
        self.policyKeyId = policyKeyId
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        schemaVersion = try c.decodeIfPresent(Int.self, forKey: .schemaVersion) ?? 1
        serverName = try c.decodeIfPresent(String.self, forKey: .serverName)
        iconUrl = try c.decodeIfPresent(String.self, forKey: .iconUrl)
        provider = try c.decodeIfPresent(AuthMode.self, forKey: .provider) ?? .clerk
        authMode = try c.decodeIfPresent(AuthMode.self, forKey: .authMode)
        apiOrigin = try c.decodeIfPresent(String.self, forKey: .apiOrigin)
        appOrigin = try c.decodeIfPresent(String.self, forKey: .appOrigin)
        allowedDomains = try c.decodeIfPresent([String].self, forKey: .allowedDomains) ?? []
        clerk = try c.decodeIfPresent(ClerkAuthConfig.self, forKey: .clerk)
        oidc = try c.decodeIfPresent(OidcAuthConfig.self, forKey: .oidc)
        network = try c.decodeIfPresent(AuthNetworkConfig.self, forKey: .network)
        push = try c.decodeIfPresent(PushConfig.self, forKey: .push)
        features = try c.decodeIfPresent([String].self, forKey: .features) ?? []
        policyPublicKey = try c.decodeIfPresent(String.self, forKey: .policyPublicKey)
        policyKeyId = try c.decodeIfPresent(String.self, forKey: .policyKeyId)
    }

    var effectiveAuthMode: AuthMode { authMode ?? provider }
    var effectivePush: PushConfig { push ?? PushConfig(mode: .cloud, relayAllowed: true) }

    func displayName(fallbackOrigin: String) -> String {
        if let serverName, !serverName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return serverName
        }
        if let host = URL(string: fallbackOrigin)?.host, !host.isEmpty {
            return host
        }
        return fallbackOrigin
    }
}

struct WellKnownServerConfig: Codable, Hashable, Sendable {
    var apiOrigin: String
    var serverName: String?
    var iconUrl: String?
    var authMode: AuthMode?
}

struct DiscoveredServer: Hashable, Sendable {
    let origin: String
    let serverId: ServerId
    let config: AuthConfig
}

struct ServerDiscoveryError: LocalizedError, Sendable {
    let message: String
    let statusCode: Int?

    init(_ message: String, statusCode: Int? = nil) {
        self.message = message
        self.statusCode = statusCode
    }

    var errorDescription: String? { message }
}

struct AuthConfigDiscovery: Sendable {
    let session: URLSession
    let defaultCloudOrigin: String

    init(session: URLSession = .shared, defaultCloudOrigin: String = ServerId.cloudOrigin) {
        self.session = session
        self.defaultCloudOrigin = defaultCloudOrigin
    }

    /// Discovers a Sikemux server from a server URL, a `sikemux://server?url=...` invite URI,
    /// a work email (`user@company.com`), or a bare company domain (`company.com`).
    func discover(_ input: String) async throws -> DiscoveredServer {
        let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw ServerDiscoveryError(String(localized: "Enter a server URL or work email."))
        }
        if let invite = ServerInviteLink.parse(trimmed, defaultCloudOrigin: defaultCloudOrigin) {
            return try await fetchServerConfig(invite.origin)
        }
        if trimmed.contains("@") && !trimmed.contains("://") {
            guard let domain = Self.extractEmailDomain(trimmed) else {
                throw ServerDiscoveryError(String(localized: "Enter a valid work email address."))
            }
            return try await discoverByDomain(domain)
        }
        let withScheme = trimmed.contains("://") ? trimmed : "https://\(trimmed)"
        guard let canonical = ServerId.canonicalOrigin(withScheme) else {
            throw ServerDiscoveryError(String(localized: "Enter a valid HTTPS server URL."))
        }
        do {
            return try await fetchServerConfig(canonical)
        } catch let primaryError {
            if !trimmed.contains("://") && !trimmed.contains(":") && !trimmed.contains("/") {
                if let viaDomain = try? await discoverByDomain(trimmed.lowercased()) {
                    return viaDomain
                }
            }
            throw primaryError
        }
    }

    /// Resolves `https://<domain>/.well-known/sikemux-server.json` and then fetches `/v1/auth/config`.
    func discoverByDomain(_ domainOrEmail: String) async throws -> DiscoveredServer {
        let domain: String?
        if domainOrEmail.contains("@") {
            domain = Self.extractEmailDomain(domainOrEmail)
        } else {
            let lowered = domainOrEmail.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            domain = Self.isValidDomain(lowered) ? lowered : nil
        }
        guard let domain else {
            throw ServerDiscoveryError(String(localized: "Invalid company domain."))
        }
        let wellKnownUrl = "https://\(domain)/.well-known/sikemux-server.json"
        let data = try await executeGet(
            urlString: wellKnownUrl,
            notFoundMessage: String(localized: "No Sikemux server found for \(domain).")
        )
        let wellKnown: WellKnownServerConfig
        do {
            wellKnown = try JSONDecoder().decode(WellKnownServerConfig.self, from: data)
        } catch {
            throw ServerDiscoveryError(String(localized: "Server discovery record for \(domain) is invalid."))
        }
        guard let origin = ServerId.canonicalOrigin(wellKnown.apiOrigin) else {
            throw ServerDiscoveryError(
                String(localized: "Discovery record for \(domain) returned an invalid server URL.")
            )
        }
        return try await fetchServerConfig(origin)
    }

    /// Fetches and decodes `GET <origin>/v1/auth/config`.
    func fetchServerConfig(_ rawOrigin: String) async throws -> DiscoveredServer {
        guard let canonical = ServerId.canonicalOrigin(rawOrigin) else {
            throw ServerDiscoveryError(String(localized: "Invalid server URL: must be HTTPS (or localhost)."))
        }
        let data = try await executeGet(
            urlString: "\(canonical)/v1/auth/config",
            notFoundMessage: String(localized: "Could not reach Sikemux server at \(canonical).")
        )
        let config: AuthConfig
        do {
            config = try JSONDecoder().decode(AuthConfig.self, from: data)
        } catch {
            throw ServerDiscoveryError(String(localized: "Server at \(canonical) returned an unreadable auth config."))
        }
        let advertisedOrigin = config.apiOrigin.flatMap(ServerId.canonicalOrigin) ?? canonical
        guard let serverId = ServerId.fromOrigin(advertisedOrigin, defaultCloudOrigin: defaultCloudOrigin) else {
            throw ServerDiscoveryError(String(localized: "Invalid server origin advertised by \(canonical)."))
        }
        return DiscoveredServer(origin: advertisedOrigin, serverId: serverId, config: config)
    }

    private func executeGet(urlString: String, notFoundMessage: String) async throws -> Data {
        guard let url = URL(string: urlString) else {
            throw ServerDiscoveryError(String(localized: "Invalid server URL."))
        }
        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.timeoutInterval = 10
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await session.data(for: request)
        } catch {
            throw ServerDiscoveryError(String(localized: "Can't reach server. Check the URL and network."))
        }
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        if status == 404 {
            throw ServerDiscoveryError(notFoundMessage, statusCode: status)
        }
        guard (200..<300).contains(status) else {
            throw ServerDiscoveryError(String(localized: "Server returned HTTP \(status)."), statusCode: status)
        }
        return data
    }

    static func extractEmailDomain(_ email: String) -> String? {
        let parts = email.trimmingCharacters(in: .whitespacesAndNewlines).split(
            separator: "@", omittingEmptySubsequences: false)
        guard parts.count == 2, !parts[0].trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        let domain = parts[1].trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return isValidDomain(domain) ? domain : nil
    }

    static func isValidDomain(_ domain: String) -> Bool {
        let labels = domain.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2 else { return false }
        for label in labels {
            guard !label.isEmpty, label.count <= 63 else { return false }
            guard let first = label.first, let last = label.last, first != "-", last != "-" else { return false }
            let validChars = label.unicodeScalars.allSatisfy { scalar in
                (scalar >= "a" && scalar <= "z") || (scalar >= "0" && scalar <= "9") || scalar == "-"
            }
            if !validChars { return false }
        }
        return true
    }
}

private func resolveEndpointUrl(_ configured: String?, apiOrigin: String, defaultPath: String) -> String {
    let raw = configured?.trimmingCharacters(in: .whitespacesAndNewlines)
    let chosen = (raw?.isEmpty == false ? raw! : defaultPath)
    if chosen.hasPrefix("https://") || chosen.hasPrefix("http://") { return chosen }
    let base = apiOrigin.hasSuffix("/") ? String(apiOrigin.dropLast()) : apiOrigin
    let path = chosen.hasPrefix("/") ? chosen : "/\(chosen)"
    return base + path
}
