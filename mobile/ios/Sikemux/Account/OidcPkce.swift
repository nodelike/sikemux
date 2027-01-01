import CryptoKit
import Foundation
import Security

/// PKCE (S256) challenge generator, authorize URL builder, and callback URL parser for self-hosted OIDC sign-in.
enum OidcPkce {
    struct Challenge: Equatable, Sendable {
        let verifier: String
        let challenge: String
        let state: String
    }

    enum CallbackResult: Equatable, Sendable {
        case code(String)
        case failure(code: String, description: String?)
    }

    static func generate() -> Challenge {
        let verifier = randomBase64URL(byteCount: 32)
        let challenge = codeChallenge(for: verifier)
        let state = randomBase64URL(byteCount: 24)
        return Challenge(verifier: verifier, challenge: challenge, state: state)
    }

    /// Computes RFC 7636 S256 code challenge: `BASE64URL(SHA256(ASCII(verifier)))` without padding.
    static func codeChallenge(for verifier: String) -> String {
        let digest = SHA256.hash(data: Data(verifier.utf8))
        return base64URLEncode(Data(digest))
    }

    static func redirectUri(scheme: String) -> String {
        "\(scheme)://auth/oidc/callback"
    }

    static func buildAuthorizeURL(
        oidc: OidcAuthConfig,
        apiOrigin: URL,
        redirectUri: String,
        challenge: Challenge,
        prompt: String? = nil
    ) -> URL? {
        guard let base = oidc.resolvedAuthorizeUrl(apiOrigin: apiOrigin),
            var components = URLComponents(url: base, resolvingAgainstBaseURL: false)
        else { return nil }
        var items = components.queryItems ?? []
        let pairs: [(String, String)] = [
            ("flow", "mobile"),
            ("redirect_uri", redirectUri),
            ("state", challenge.state),
            ("code_challenge", challenge.challenge),
            ("code_challenge_method", "S256"),
        ]
        for (name, value) in pairs {
            items.removeAll { $0.name == name }
            items.append(URLQueryItem(name: name, value: value))
        }
        if let prompt, !prompt.isEmpty {
            items.removeAll { $0.name == "prompt" }
            items.append(URLQueryItem(name: "prompt", value: prompt))
        }
        components.queryItems = items
        return components.url
    }

    static func isCallbackURL(_ url: URL, scheme: String) -> Bool {
        guard url.scheme?.lowercased() == scheme.lowercased() else { return false }
        let host = url.host?.lowercased() ?? ""
        let path = url.path.trimmingCharacters(in: CharacterSet(charactersIn: "/")).lowercased()
        return host == "auth" && path == "oidc/callback"
    }

    static func parseCallback(_ url: URL, scheme: String, expectedState: String) -> CallbackResult? {
        guard isCallbackURL(url, scheme: scheme) else { return nil }
        let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        var query: [String: String] = [:]
        for item in items {
            if let value = item.value { query[item.name] = value }
        }
        if let error = query["error"], !error.isEmpty {
            return .failure(code: error, description: query["error_description"])
        }
        guard let state = query["state"], state == expectedState else {
            return .failure(code: "state_mismatch", description: String(localized: "The sign-in state did not match."))
        }
        guard let code = query["code"], !code.isEmpty else {
            return .failure(
                code: "missing_code",
                description: String(localized: "The sign-in callback did not include an authorization code."))
        }
        return .code(code)
    }

    /// Every server shares one callback address, so the callback has to say which server answered (RFC 9207). Without
    /// it, a hostile server could pass the person on to their real one and collect the code meant for that.
    static func cameFrom(_ origin: String, _ callback: URL) -> Bool {
        let items = URLComponents(url: callback, resolvingAgainstBaseURL: false)?.queryItems ?? []
        let issuers = items.filter { $0.name == "iss" }.compactMap(\.value)
        return issuers.count == 1 && ServerId.canonicalOrigin(issuers[0]) == ServerId.canonicalOrigin(origin)
    }

    static func base64URLEncode(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    static func base64URLDecode(_ raw: String) -> Data? {
        var padded = raw.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        let remainder = padded.count % 4
        if remainder > 0 { padded.append(String(repeating: "=", count: 4 - remainder)) }
        return Data(base64Encoded: padded)
    }

    private static func randomBase64URL(byteCount: Int) -> String {
        var bytes = [UInt8](repeating: 0, count: byteCount)
        _ = SecRandomCopyBytes(kSecRandomDefault, byteCount, &bytes)
        return base64URLEncode(Data(bytes))
    }
}

/// Authenticated user metadata returned by a self-hosted OIDC exchange or refresh.
struct OidcUser: Codable, Equatable, Sendable {
    let id: String
    let email: String?
    let name: String?
    let imageUrl: String?

    var displayName: String {
        if let name, !name.isEmpty { return name }
        if let email, !email.isEmpty { return email }
        return id
    }
}

/// Persisted OIDC bearer/refresh session for one self-hosted server.
struct OidcSession: Codable, Equatable, Sendable {
    let accessToken: String
    let refreshToken: String?
    let expiresAtEpochSeconds: Int64?
    let user: OidcUser
    let providerLabel: String?
    /// The server stopped taking this session, so the person has to sign in again.
    var expired: Bool?

    func isFresh(nowEpochSeconds: Int64 = Int64(Date().timeIntervalSince1970), marginSeconds: Int64 = 30) -> Bool {
        guard let exp = expiresAtEpochSeconds else { return true }
        return exp - nowEpochSeconds > marginSeconds
    }
}

enum OidcAuthError: LocalizedError, Equatable, Sendable, TokenStatusError {
    case notConfigured
    case invalidEndpoint
    case callbackFailed(String)
    case exchangeFailed(status: Int?, code: String? = nil, message: String)
    case signedOut

    var isTerminalAuthFailure: Bool {
        switch self {
        case .signedOut:
            true
        case .exchangeFailed(let status, let code, _):
            status == 401 || code?.lowercased() == "invalid_grant"
        case .notConfigured, .invalidEndpoint, .callbackFailed:
            false
        }
    }

    var tokenErrorStatus: Int? {
        if case .exchangeFailed(let status, _, _) = self { return status }
        return nil
    }

    var tokenErrorMessage: String {
        errorDescription ?? String(localized: "Sign in again.")
    }

    var isTerminalTokenFailure: Bool { isTerminalAuthFailure }

    var errorDescription: String? {
        switch self {
        case .notConfigured: String(localized: "This server does not have OIDC sign-in configured.")
        case .invalidEndpoint: String(localized: "This server returned an invalid OIDC address.")
        case .callbackFailed(let detail): detail
        case .exchangeFailed(_, _, let message): message
        case .signedOut: String(localized: "Sign in again.")
        }
    }
}

/// Decodes OIDC exchange and refresh payloads supporting both camelCase and snake_case wire shapes.
enum OidcSessionDecoder {
    static func decode(
        data: Data,
        providerLabel: String?,
        fallbackUser: OidcUser?,
        fallbackRefreshToken: String? = nil,
        nowEpochSeconds: Int64 = Int64(Date().timeIntervalSince1970)
    ) throws -> OidcSession {
        guard let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw OidcAuthError.exchangeFailed(status: nil, message: String(localized: "Unexpected sign-in response."))
        }
        let accessToken = stringField(object, ["accessToken", "access_token", "token"]) ?? ""
        guard !accessToken.isEmpty else {
            throw OidcAuthError.exchangeFailed(
                status: nil, message: String(localized: "Server did not return an access token."))
        }
        let refreshToken = stringField(object, ["refreshToken", "refresh_token"]) ?? fallbackRefreshToken
        let expiresAt = resolveExpiry(object: object, accessToken: accessToken, nowEpochSeconds: nowEpochSeconds)
        let user = resolveUser(object: object, accessToken: accessToken, fallback: fallbackUser)
        return OidcSession(
            accessToken: accessToken,
            refreshToken: refreshToken,
            expiresAtEpochSeconds: expiresAt,
            user: user,
            providerLabel: providerLabel
        )
    }

    static func parseError(status: Int, data: Data) -> (code: String?, message: String) {
        let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        let nested = object?["error"] as? [String: Any]
        let code =
            nested.flatMap { stringField($0, ["code"]) }
            ?? object.flatMap { stringField($0, ["error", "code"]) }
        let message =
            nested.flatMap { stringField($0, ["message", "error_description"]) }
            ?? object.flatMap { stringField($0, ["message", "error_description"]) }
            ?? String(localized: "Sign-in failed (\(status)).")
        return (code, message)
    }

    private static func stringField(_ object: [String: Any], _ keys: [String]) -> String? {
        for key in keys {
            if let value = object[key] as? String, !value.isEmpty { return value }
        }
        return nil
    }

    private static func int64Field(_ object: [String: Any], _ keys: [String]) -> Int64? {
        for key in keys {
            if let num = object[key] as? NSNumber { return num.int64Value }
            if let str = object[key] as? String, let parsed = Int64(str) { return parsed }
        }
        return nil
    }

    private static func resolveExpiry(
        object: [String: Any],
        accessToken: String,
        nowEpochSeconds: Int64
    ) -> Int64? {
        if let raw = int64Field(object, ["expiresAt", "expires_at"]) {
            return raw > 10_000_000_000 ? raw / 1000 : raw
        }
        if let iso = stringField(object, ["expiresAt", "expires_at"]),
            let date = ISO8601DateFormatter().date(from: iso)
        {
            return Int64(date.timeIntervalSince1970)
        }
        if let expiresIn = int64Field(object, ["expiresIn", "expires_in"]), expiresIn > 0 {
            return nowEpochSeconds + expiresIn
        }
        if let claims = jwtClaims(accessToken), let exp = int64Field(claims, ["exp"]) {
            return exp
        }
        return nil
    }

    private static func resolveUser(
        object: [String: Any],
        accessToken: String,
        fallback: OidcUser?
    ) -> OidcUser {
        let userDict = object["user"] as? [String: Any]
        let claims = jwtClaims(accessToken)
        let id =
            userDict.flatMap { stringField($0, ["id", "userId", "user_id", "sub"]) }
            ?? stringField(object, ["userId", "user_id", "sub"])
            ?? claims.flatMap { stringField($0, ["sub", "userId", "user_id"]) }
            ?? fallback?.id
            ?? "oidc-user"
        let email =
            userDict.flatMap { stringField($0, ["email"]) }
            ?? stringField(object, ["email"])
            ?? claims.flatMap { stringField($0, ["email"]) }
            ?? fallback?.email
        let name =
            userDict.flatMap { stringField($0, ["name", "displayName", "display_name"]) }
            ?? stringField(object, ["name", "displayName", "display_name"])
            ?? claims.flatMap { stringField($0, ["name"]) }
            ?? fallback?.name
        let imageUrl =
            userDict.flatMap { stringField($0, ["imageUrl", "image_url", "avatarUrl", "avatar_url", "picture"]) }
            ?? stringField(object, ["imageUrl", "image_url", "picture"])
            ?? fallback?.imageUrl
        return OidcUser(id: id, email: email, name: name, imageUrl: imageUrl)
    }

    private static func jwtClaims(_ jwt: String) -> [String: Any]? {
        let parts = jwt.split(separator: ".")
        guard parts.count > 1, let data = OidcPkce.base64URLDecode(String(parts[1])) else { return nil }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
    }
}
