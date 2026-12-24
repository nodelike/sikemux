import Foundation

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
