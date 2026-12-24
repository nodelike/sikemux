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
        isCloud ? AccountHosts.shared.loaded : selfHostedHostsLoaded
    }

    var hostsProblem: String? {
        isCloud ? AccountHosts.shared.problem : selfHostedHostsProblem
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
            userId: userId,
            userDisplayName: userDisplayName,
            status: status,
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
        oidc?.load()
        Task { _ = await network.relays() }
        Task { await refreshAuthConfig() }
        follow(userId)
        onChange?()
    }

    func refreshAuthConfig() async {
        guard !isCloud else { return }
        if let discovered = try? await AuthConfigDiscovery().fetchServerConfig(origin.absoluteString) {
            applyAuthConfig(discovered.config)
        }
    }

    @discardableResult
    func signInOidc(prompt: String? = nil) async throws -> OidcSession {
        guard let oidc else { throw OidcAuthError.notConfigured }
        if authConfig?.oidc == nil {
            let discovered = try await AuthConfigDiscovery().fetchServerConfig(origin.absoluteString)
            applyAuthConfig(discovered.config)
        }
        let session = try await oidc.signIn(prompt: prompt)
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
}
