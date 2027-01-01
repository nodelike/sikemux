import Foundation
import OSLog
import Observation

private let oidcLog = Logger(subsystem: "com.nodelike.sikemux", category: "oidc")

/// Manages PKCE authorization, token exchange, Keychain storage, and automatic refresh for one self-hosted server.
@MainActor @Observable
final class OidcSessionClient {
    let serverId: ServerId
    let apiOrigin: URL

    private(set) var session: OidcSession?

    @ObservationIgnored private var authConfigProvider: @MainActor () -> AuthConfig?
    @ObservationIgnored private let urlSession: URLSession
    @ObservationIgnored private let keychainItem: String
    @ObservationIgnored private var refreshing: Task<OidcSession, Error>?
    @ObservationIgnored var onExpired: (() -> Void)?

    init(
        serverId: ServerId,
        apiOrigin: URL,
        authConfigProvider: @escaping @MainActor () -> AuthConfig? = { nil },
        urlSession: URLSession = .shared
    ) {
        self.serverId = serverId
        self.apiOrigin = apiOrigin
        self.authConfigProvider = authConfigProvider
        self.urlSession = urlSession
        self.keychainItem = "sikemux.oidc-session.\(serverId.rawValue)"
    }

    func setAuthConfigProvider(_ provider: @escaping @MainActor () -> AuthConfig?) {
        authConfigProvider = provider
    }

    var isExpired: Bool { session?.expired == true }
    var isSignedIn: Bool { session != nil && !isExpired }
    var userId: String? { isSignedIn ? session?.user.id : nil }

    func load() async {
        do {
            guard let raw = try await Keychain.onceUnlocked({ try Keychain.app.read(keychainItem) }) else {
                session = nil
                return
            }
            session = try JSONDecoder().decode(OidcSession.self, from: Data(raw.utf8))
        } catch {
            oidcLog.error(
                "could not read saved OIDC session for \(self.serverId.rawValue, privacy: .public): \(error, privacy: .public)"
            )
            session = nil
        }
    }

    /// Runs the full Authorization Code + PKCE S256 sign-in flow via `ASWebAuthenticationSession`.
    @discardableResult
    func signIn(prompt: String? = nil) async throws -> OidcSession {
        #if DEBUG
            if ShowcaseServers.current != nil {
                let made = OidcSession.showcase()
                pretend(made)
                return made
            }
        #endif
        guard let oidc = authConfigProvider()?.oidc else { throw OidcAuthError.notConfigured }
        let redirect = OidcPkce.redirectUri(scheme: Config.urlScheme)
        let challenge = OidcPkce.generate()
        guard
            let authorizeURL = OidcPkce.buildAuthorizeURL(
                oidc: oidc, apiOrigin: apiOrigin, redirectUri: redirect, challenge: challenge, prompt: prompt)
        else {
            throw OidcAuthError.invalidEndpoint
        }
        let callbackURL = try await WebSheet.open(authorizeURL, scheme: Config.urlScheme)
        guard let parsed = OidcPkce.parseCallback(callbackURL, scheme: Config.urlScheme, expectedState: challenge.state)
        else {
            throw OidcAuthError.callbackFailed(String(localized: "Unexpected sign-in callback."))
        }
        switch parsed {
        case .failure(let code, let description):
            throw OidcAuthError.callbackFailed(description ?? code)
        case .code(let code):
            guard OidcPkce.cameFrom(apiOrigin.absoluteString, callbackURL) else {
                throw OidcAuthError.callbackFailed(
                    String(localized: "This sign-in came back from a different server. Try again."))
            }
            return try await exchangeCode(
                code: code, verifier: challenge.verifier, redirectUri: redirect, oidc: oidc)
        }
    }

    #if DEBUG
        func pretend(_ session: OidcSession?) { self.session = session }
    #endif

    /// Exchanges an authorization code and PKCE verifier at `oidc.mobileExchangeUrl`.
    @discardableResult
    func exchangeCode(
        code: String,
        verifier: String,
        redirectUri: String,
        oidc: OidcAuthConfig
    ) async throws -> OidcSession {
        guard let exchangeURL = oidc.resolvedMobileExchangeUrl(apiOrigin: apiOrigin) else {
            throw OidcAuthError.invalidEndpoint
        }
        struct ExchangeBody: Encodable {
            let code: String
            let codeVerifier: String
            let redirectUri: String
        }
        let data = try await postJSON(
            url: exchangeURL,
            body: ExchangeBody(code: code, codeVerifier: verifier, redirectUri: redirectUri),
            bearer: nil
        )
        let next = try OidcSessionDecoder.decode(data: data, providerLabel: oidc.label, fallbackUser: nil)
        persist(next)
        return next
    }

    /// Returns a valid bearer token, proactively refreshing when within 30 seconds of expiry.
    func token(fresh: Bool = false) async throws -> String {
        guard let current = session, !isExpired else { throw OidcAuthError.signedOut }
        if !fresh, current.isFresh() { return current.accessToken }
        let updated = try await refresh()
        return updated.accessToken
    }

    @discardableResult
    func refresh() async throws -> OidcSession {
        if let refreshing { return try await refreshing.value }
        let task = Task { try await performRefresh() }
        refreshing = task
        defer { refreshing = nil }
        return try await task.value
    }

    /// Clears the local credentials, then tells the server without making anyone wait for it.
    func signOut() {
        let current = session
        forget()
        guard let current, current.expired != true, let oidc = authConfigProvider()?.oidc,
            let logoutURL = oidc.resolvedLogoutUrl(apiOrigin: apiOrigin)
        else { return }
        struct LogoutBody: Encodable {
            let refreshToken: String?
        }
        Task {
            _ = try? await postJSON(
                url: logoutURL,
                body: LogoutBody(refreshToken: current.refreshToken),
                bearer: current.accessToken
            )
        }
    }

    /// Clears persisted credentials for this server without network traffic.
    func forget() {
        refreshing?.cancel()
        refreshing = nil
        session = nil
        Keychain.app.delete(keychainItem)
    }

    private func expire() {
        guard let current = session else { return }
        persist(
            OidcSession(
                accessToken: "", refreshToken: nil, expiresAtEpochSeconds: nil, user: current.user,
                providerLabel: current.providerLabel, expired: true))
        onExpired?()
    }

    private func performRefresh() async throws -> OidcSession {
        guard let current = session, !isExpired else { throw OidcAuthError.signedOut }
        guard let refreshToken = current.refreshToken, !refreshToken.isEmpty else {
            expire()
            throw OidcAuthError.signedOut
        }
        guard let oidc = authConfigProvider()?.oidc,
            let refreshURL = oidc.resolvedRefreshUrl(apiOrigin: apiOrigin)
        else {
            throw OidcAuthError.invalidEndpoint
        }
        struct RefreshBody: Encodable {
            let refreshToken: String
        }
        do {
            let data = try await postJSON(
                url: refreshURL, body: RefreshBody(refreshToken: refreshToken), bearer: nil)
            // Signing out cancels this, and what it brings back must not sign the person in again.
            try Task.checkCancellation()
            let next = try OidcSessionDecoder.decode(
                data: data,
                providerLabel: current.providerLabel ?? oidc.label,
                fallbackUser: current.user,
                fallbackRefreshToken: refreshToken
            )
            guard session == current else { return next }
            persist(next)
            return next
        } catch let error as OidcAuthError {
            if error.isTerminalAuthFailure, session == current {
                expire()
            }
            throw error
        }
    }

    private func postJSON<Body: Encodable>(url: URL, body: Body, bearer: String?) async throws -> Data {
        var request = URLRequest(url: url, timeoutInterval: 30)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue("1", forHTTPHeaderField: "X-Sikemux-Auth")
        if let bearer {
            request.setValue("Bearer \(bearer)", forHTTPHeaderField: "Authorization")
        }
        request.httpBody = try JSONEncoder().encode(body)
        let (data, response): (Data, URLResponse)
        do {
            (data, response) = try await urlSession.data(for: request)
        } catch is CancellationError {
            throw CancellationError()
        } catch let urlError as URLError where urlError.code == .cancelled && Task.isCancelled {
            throw CancellationError()
        } catch {
            throw OidcAuthError.exchangeFailed(status: nil, code: nil, message: AccountAPI.offline)
        }
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(status) else {
            let parsed = OidcSessionDecoder.parseError(status: status, data: data)
            throw OidcAuthError.exchangeFailed(status: status, code: parsed.code, message: parsed.message)
        }
        return data
    }

    private func persist(_ next: OidcSession) {
        session = next
        do {
            let data = try JSONEncoder().encode(next)
            try Keychain.app.write(keychainItem, String(decoding: data, as: UTF8.self))
        } catch {
            oidcLog.error(
                "could not save OIDC session for \(self.serverId.rawValue, privacy: .public): \(error, privacy: .public)"
            )
        }
    }
}
