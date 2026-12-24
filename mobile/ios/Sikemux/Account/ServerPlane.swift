import Foundation
import Observation
import SikemuxCore

/// Isolated networking, auth, registration, live WebSocket, and host plane for a single Sikemux server.
/// Cloud (`serverId.isCloud`) delegates to the existing `Account`/`AccountSession`/`AccountHosts`/`Identity`/`Network`
/// singletons so legacy Cloud flows and migrations keep working seamlessly.
@MainActor @Observable
final class ServerPlane {
    let serverId: ServerId
    let origin: URL
    let network: Network
    let identity: Identity
    let api: AccountAPIClient
    let oidc: OidcSessionClient?

    private(set) var authConfig: AuthConfig?
    var selfHostedStatus: AccountStatus?
    var selfHostedHosts: [WireDevice] = []
    var selfHostedHostsLoaded = false
    var selfHostedHostsProblem: String?
    var newDevice: WireDevice?
    var removeProblem: String?

    @ObservationIgnored var onChange: (() -> Void)?
    @ObservationIgnored var live: LiveAccount?
    @ObservationIgnored var registered = false
    @ObservationIgnored var registering = false
    @ObservationIgnored var front = true
    @ObservationIgnored var attempt = 0
    @ObservationIgnored var retrying: Task<Void, Never>?
    @ObservationIgnored var hostsReading = 0
    @ObservationIgnored var currentUserId: String?

    init(
        serverId: ServerId,
        origin: URL,
        authConfig: AuthConfig?,
        network: Network? = nil,
        identity: Identity? = nil
    ) {
        self.serverId = serverId
        self.origin = origin
        self.authConfig = authConfig
        if serverId.isCloud {
            self.network = network ?? Network.shared
            self.identity = identity ?? Identity.shared
            self.oidc = nil
            self.api = AccountAPIClient.cloud
        } else {
            let scopedNetwork =
                network
                ?? Network(
                    serverId: serverId,
                    apiUrl: origin,
                    allowCloudFallback: false,
                    seedRelays: authConfig?.network?.relays.map {
                        Relay(url: $0.url, region: $0.region, quicPort: $0.quicPort)
                    } ?? []
                )
            let scopedIdentity = identity ?? Identity(serverId: serverId, network: scopedNetwork)
            self.network = scopedNetwork
            self.identity = scopedIdentity
            let oidcClient = OidcSessionClient(serverId: serverId, apiOrigin: origin)
            self.oidc = oidcClient
            self.api = AccountAPIClient(
                apiUrl: origin,
                isCloud: false,
                tokenProvider: { fresh in try await oidcClient.token(fresh: fresh) }
            )
            oidcClient.setAuthConfigProvider { [weak self] in self?.authConfig }
            oidcClient.onExpired = { [weak self] in self?.expired() }
        }
    }

    var isCloud: Bool { serverId.isCloud }

    var displayName: String {
        if let name = authConfig?.serverName, !name.isEmpty { return name }
        if isCloud { return "Sikemux Cloud" }
        return origin.host ?? origin.absoluteString
    }

    var iconUrl: String? { authConfig?.iconUrl }

    var authMode: AuthMode {
        authConfig?.authMode ?? (isCloud ? .clerk : .oidc)
    }

    var pushEnabled: Bool {
        guard let push = authConfig?.push else { return isCloud }
        return push.mode != .none && push.relayAllowed
    }

    var isSignedIn: Bool {
        isCloud ? Account.shared.isSignedIn : (oidc?.isSignedIn ?? false)
    }

    var isExpired: Bool { oidc?.isExpired ?? false }

    /// Somebody's account is on this server, even when its sign-in has run out.
    var hasAccount: Bool { isSignedIn || isExpired }

    var userId: String? {
        isCloud ? Account.shared.userId : oidc?.userId
    }

    var userDisplayName: String? {
        if isCloud {
            return Account.shared.user?.name ?? Account.shared.user?.email
        }
        return oidc?.session?.user.displayName
    }

    var status: AccountStatus? {
        isCloud ? AccountSession.shared.status : selfHostedStatus
    }

    var hosts: [WireDevice] {
        isCloud ? AccountHosts.shared.cloudHosts : selfHostedHosts
    }

    var hostsLoaded: Bool {
        isCloud ? AccountHosts.shared.cloudLoaded : selfHostedHostsLoaded
    }

    var hostsProblem: String? {
        isCloud ? AccountHosts.shared.cloudProblem : selfHostedHostsProblem
    }

    var summary: ServerSummary {
        let isPending: Bool
        if case .pendingApproval = status { isPending = true } else { isPending = false }
        return ServerSummary(
            serverId: serverId,
            origin: origin.absoluteString,
            displayName: displayName,
            iconUrl: iconUrl,
            authMode: authMode,
            isCloud: isCloud,
            isSignedIn: isSignedIn,
            isExpired: isExpired,
            userId: userId,
            userDisplayName: userDisplayName,
            status: status,
            hostsProblem: hostsProblem,
            hostCount: hosts.count,
            pushEnabled: pushEnabled,
            oidcProviderLabel: authConfig?.oidc?.label,
            oidcProviderKind: authConfig?.oidc?.providerKind,
            isPendingApproval: isPending
        )
    }

    func token(fresh: Bool = false) async throws -> String {
        if isCloud { return try await Account.shared.token(fresh: fresh) }
        guard let oidc else { throw OidcAuthError.notConfigured }
        return try await oidc.token(fresh: fresh)
    }

    func applyAuthConfig(_ config: AuthConfig) {
        authConfig = config
        network.seedFromAuthConfig(config.network)
        onChange?()
    }

    func load() async {
        if isCloud {
            Task { _ = await network.relays() }
            return
        }
        await oidc?.load()
        Task { _ = await network.relays() }
        Task { await refreshAuthConfig() }
        follow(userId)
        onChange?()
    }

    func refreshAuthConfig() async {
        guard !isCloud else { return }
        if let config = try? await AuthConfigDiscovery().refreshedConfig(of: serverId, at: origin.absoluteString) {
            applyAuthConfig(config)
        }
    }

    @discardableResult
    func signInOidc(prompt: String? = nil) async throws -> OidcSession {
        guard let oidc else { throw OidcAuthError.notConfigured }
        if authConfig?.oidc == nil {
            guard
                let config = try await AuthConfigDiscovery().refreshedConfig(of: serverId, at: origin.absoluteString)
            else { throw OidcAuthError.notConfigured }
            applyAuthConfig(config)
        }
        let before = oidc.session?.user.id
        let session = try await oidc.signIn(prompt: prompt)
        if let before, before != session.user.id {
            await forgetAccount()
            await identity.rotateKey()
        }
        follow(session.user.id)
        onChange?()
        return session
    }

    func foreground() {
        front = true
        if isCloud {
            AccountSession.shared.foreground()
            return
        }
        if registered {
            live?.start()
        } else {
            retryRegistration()
        }
    }

    func background() {
        front = false
        if isCloud {
            AccountSession.shared.background()
            return
        }
        retrying?.cancel()
        live?.stop()
    }

    func networkBack() {
        guard !isCloud, currentUserId != nil else { return }
        network.askAgain()
        if !registered {
            retryRegistration()
            return
        }
        live?.nudge()
        retryHosts()
    }

    func retryRegistration() {
        if isCloud {
            AccountSession.shared.retryNow()
            return
        }
        guard currentUserId != nil, !registered, !registering else { return }
        attempt = 0
        register()
    }

    /// Tries the server again as the person asked, returning once it has answered or failed to.
    func retry() async {
        network.askAgain()
        guard !isCloud else {
            AccountSession.shared.retryNow()
            await AccountHosts.shared.read().value
            return
        }
        guard currentUserId != nil else { return }
        if registered {
            live?.nudge()
            await readHosts()?.value
            return
        }
        attempt = 0
        await register()?.value
        if registered { await readHosts()?.value }
    }
}
