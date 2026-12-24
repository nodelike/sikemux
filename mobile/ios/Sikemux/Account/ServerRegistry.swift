import Foundation
import OSLog
import Observation
import SikemuxCore

private let registryLog = Logger(subsystem: "com.nodelike.sikemux", category: "servers")

/// Persisted metadata for one configured Sikemux server plane.
struct PersistedServerEntry: Codable, Equatable, Sendable {
    var serverId: ServerId
    var origin: String
    var serverName: String?
    var iconUrl: String?
    var authConfig: AuthConfig?
    var addedAtEpochMs: Int64
}

private struct PersistedServersDocument: Codable {
    var version: Int = 1
    var activeServerId: ServerId = .cloud
    var entries: [PersistedServerEntry]
}

/// UI-ready read model for one configured server plane (Cloud or Self-Hosted EE).
struct ServerSummary: Equatable, Identifiable, Sendable {
    var id: ServerId { serverId }
    let serverId: ServerId
    let origin: String
    let displayName: String
    let iconUrl: String?
    let authMode: AuthMode
    let isCloud: Bool
    let isSignedIn: Bool
    let userId: String?
    let userDisplayName: String?
    let status: AccountStatus?
    let hostCount: Int
    let pushEnabled: Bool
    let oidcProviderLabel: String?
    let oidcProviderKind: OidcProviderKind?
    let isPendingApproval: Bool
}

/// Host entry tagged with its owning `ServerId` for unified multi-server aggregation.
struct ServerHostEntry: Equatable, Identifiable {
    var id: String { "\(serverId.rawValue):\(device.key)" }
    let serverId: ServerId
    let serverName: String
    let device: WireDevice
}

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
    private(set) var selfHostedStatus: AccountStatus?
    private(set) var selfHostedHosts: [WireDevice] = []
    private(set) var selfHostedHostsLoaded = false
    private(set) var selfHostedHostsProblem: String?
    var newDevice: WireDevice?
    var removeProblem: String?

    @ObservationIgnored var onChange: (() -> Void)?
    @ObservationIgnored private var live: LiveAccount?
    @ObservationIgnored private var registered = false
    @ObservationIgnored private var registering = false
    @ObservationIgnored private var front = true
    @ObservationIgnored private var attempt = 0
    @ObservationIgnored private var retrying: Task<Void, Never>?
    @ObservationIgnored private var hostsReading = 0
    @ObservationIgnored private var currentUserId: String?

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
            let oidcClient = OidcSessionClient(
                serverId: serverId,
                apiOrigin: origin
            )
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

    func readHosts() {
        if isCloud {
            AccountHosts.shared.read()
            return
        }
        guard currentUserId != nil else { return }
        hostsReading += 1
        let current = hostsReading
        Task {
            do {
                let found = try await api.hosts()
                guard current == hostsReading else { return }
                selfHostedHosts = found
                selfHostedHostsLoaded = true
                selfHostedHostsProblem = nil
                onChange?()
                HostJoins.shared.joinNew()
            } catch {
                guard current == hostsReading else { return }
                selfHostedHostsProblem = Sikemux.problem(error)
                onChange?()
            }
        }
    }

    func retryHosts() {
        if isCloud {
            AccountHosts.shared.retry()
            return
        }
        if !selfHostedHostsLoaded || selfHostedHostsProblem != nil { readHosts() }
    }

    func removeDevice(_ device: WireDevice) {
        if isCloud {
            AccountSession.shared.remove(device)
            return
        }
        Task {
            do {
                try await api.removeDevice(device.key)
                readHosts()
            } catch {
                removeProblem = Sikemux.problem(error)
            }
        }
    }

    /// Takes this phone off the self-hosted server cleanly, then clears local state.
    func signOut() async throws {
        if isCloud {
            try await Leave.signOut()
            return
        }
        try await Notify.shared.stopPush(for: serverId)
        try await api.removePhone(identity: identity)
        await signOutHere(confirmed: true)
    }

    /// Clears local session, paired hosts, live cursor, and credentials for this server plane only.
    func signOutHere(confirmed: Bool) async {
        if isCloud {
            await Leave.signOutHere(confirmed: confirmed)
            return
        }
        follow(nil)
        await Notify.shared.forget(serverId: serverId)
        HostJoins.shared.forgetServer(serverId)
        await withTaskGroup(of: Void.self) { group in
            for device in Hub.shared.devices where device.owningServerId == serverId {
                group.addTask { await Hub.shared.forget(device.core) }
            }
        }
        LiveAccount.forgetCursor(for: serverId)
        if !confirmed { await identity.rotateKey() }
        await oidc?.signOut()
        onChange?()
    }

    /// Tears down and wipes all persisted credentials, identity keys, cursors, and cached relays for removal.
    func tearDownAndClear() async {
        guard !isCloud else { return }
        follow(nil)
        await Notify.shared.forget(serverId: serverId)
        HostJoins.shared.forgetServer(serverId)
        await withTaskGroup(of: Void.self) { group in
            for device in Hub.shared.devices where device.owningServerId == serverId {
                group.addTask { await Hub.shared.forget(device.core) }
            }
        }
        LiveAccount.forgetCursor(for: serverId)
        oidc?.forget()
        network.clearCache()
        await identity.clearServerIdentity()
        onChange?()
    }

    private func follow(_ nextUserId: String?) {
        guard !isCloud, nextUserId != currentUserId else { return }
        endSession()
        currentUserId = nextUserId
        HostJoins.shared.follow(serverId: serverId, account: nextUserId)
        guard nextUserId != nil else {
            onChange?()
            return
        }
        live = LiveAccount(
            handlers: .init(
                hostsChanged: { [weak self] in self?.readHosts() },
                stashChanged: { StashStore.shared.changed() },
                deviceAdded: { [weak self] key in Task { await self?.askAbout(key) } },
                ready: { [weak self] in self?.retryHosts() },
                gone: { [weak self] _ in
                    Task { await self?.signOutHere(confirmed: true) }
                }
            ),
            serverId: serverId,
            apiUrl: origin,
            identity: identity,
            tokenProvider: { [weak self] in
                guard let self else { throw OidcAuthError.signedOut }
                return try await self.token(fresh: false)
            },
            isSignedInProvider: { [weak self] in self?.isSignedIn ?? false }
        )
        readHosts()
        register()
    }

    private func endSession() {
        retrying?.cancel()
        retrying = nil
        live?.stop()
        live = nil
        registered = false
        registering = false
        attempt = 0
        selfHostedStatus = nil
        newDevice = nil
        hostsReading += 1
        selfHostedHosts = []
        selfHostedHostsLoaded = false
        selfHostedHostsProblem = nil
    }

    private func register() {
        guard !isCloud, let userId = currentUserId, !registering else { return }
        retrying?.cancel()
        registering = true
        selfHostedStatus = .registering
        onChange?()
        Task {
            do {
                let phone = try await api.registerPhone(userId: userId, identity: identity)
                registering = false
                guard self.currentUserId == userId else { return }
                registered = true
                selfHostedStatus = .registered
                if front { live?.start() }
                onChange?()
                if pushEnabled {
                    await Notify.shared.phoneAdded(at: phone.createdAt, serverId: serverId)
                }
            } catch {
                registering = false
                guard self.currentUserId == userId else { return }
                if let deleting = error as? AccountDeleting {
                    selfHostedStatus = .deleting(deletesAt: deleting.deletesAt)
                    onChange?()
                    return
                }
                let problem = error as? ApiProblem
                if problem?.code == .devicePendingApproval {
                    selfHostedStatus = .pendingApproval(message: problem!.message)
                    onChange?()
                    return
                }
                let retryable = problem == nil || problem!.unreachable || problem!.status == 429
                selfHostedStatus = .failed(problem: Sikemux.problem(error), retrying: retryable)
                onChange?()
                guard retryable, front else { return }
                let wait = AccountSession.backoff(attempt)
                attempt += 1
                retrying = Task {
                    try? await Task.sleep(for: .seconds(wait))
                    if !Task.isCancelled { self.register() }
                }
            }
        }
    }

    private func askAbout(_ key: String) async {
        do {
            newDevice = try await api.device(key)
        } catch {
            registryLog.error(
                "could not read new device on \(self.serverId.rawValue, privacy: .public): \(error, privacy: .public)")
        }
    }
}

/// Manages `0..N` simultaneous Sikemux server planes (Cloud + Self-Hosted EE side-by-side).
/// Persists server entries, aggregates hosts across every signed-in plane, and routes every API/relay/device call
/// strictly to the owning server plane with zero cross-server leakage.
@MainActor @Observable
final class ServerRegistry: ServerDeviceResolver {
    static let shared = ServerRegistry()

    private(set) var servers: [ServerSummary] = []
    private(set) var activeServerId: ServerId = .cloud
    private(set) var allHosts: [ServerHostEntry] = []
    private(set) var hasSignedInServer = false
    /// Pending server invite parsed from `sikemux://server?url=...` awaiting UI confirmation.
    var pendingInvite: ServerInvite?

    @ObservationIgnored private let storageFile: URL
    @ObservationIgnored private let defaultCloudOrigin: String
    @ObservationIgnored private var orderedIds: [ServerId] = [.cloud]
    @ObservationIgnored private var planesById: [ServerId: ServerPlane] = [:]
    @ObservationIgnored private var persistedEntries: [ServerId: PersistedServerEntry] = [:]
    @ObservationIgnored private var loaded = false

    init(
        storageFile: URL? = nil,
        defaultCloudOrigin: String = Config.apiUrl.absoluteString
    ) {
        self.storageFile = storageFile ?? URL.documentsDirectory.appending(path: "servers.json")
        self.defaultCloudOrigin = ServerId.canonicalOrigin(defaultCloudOrigin) ?? ServerId.cloudOrigin
        ensureCloudPlane()
        recompute()
    }

    /// Canonical origin URL of the active server plane.
    var serverUrl: URL { activePlane.origin }

    /// Discovered `AuthConfig` of the active server plane, if available.
    var authConfig: AuthConfig? { activePlane.authConfig }

    var cloudPlane: ServerPlane {
        ensureCloudPlane()
        return planesById[.cloud]!
    }

    var activePlane: ServerPlane {
        planesById[activeServerId] ?? cloudPlane
    }

    var planes: [ServerPlane] {
        orderedIds.compactMap { planesById[$0] }
    }

    // MARK: - ServerDeviceResolver

    func identity(for serverId: ServerId) -> Identity {
        plane(forServerId: serverId).identity
    }

    func network(for serverId: ServerId) -> Network {
        plane(forServerId: serverId).network
    }

    var allIdentities: [Identity] {
        planes.map(\.identity)
    }

    var allNetworks: [Network] {
        planes.map(\.network)
    }

    // MARK: - Discovery & Invite Helpers

    /// Discovers a Sikemux server from either a URL (`https://sikemux.swishx.com`) or work email (`alice@swishx.com`).
    func discoverServer(_ urlOrEmail: String) async throws -> DiscoveredServer {
        try await AuthConfigDiscovery(defaultCloudOrigin: defaultCloudOrigin).discover(urlOrEmail)
    }

    /// Parses and validates a `sikemux://server?url=...` invite URI.
    nonisolated func parseServerInviteUri(_ raw: String) -> ServerInvite? {
        ServerInviteLink.parse(raw, defaultCloudOrigin: defaultCloudOrigin)
    }

    func onInvite(_ invite: ServerInvite) {
        pendingInvite = invite
    }

    func dismissPendingInvite() {
        pendingInvite = nil
    }

    // MARK: - Lifecycle

    func loadAll() async {
        guard !loaded else { return }
        loaded = true
        restorePersisted()
        recompute()
        for plane in planes {
            await plane.load()
        }
        syncSnapshot()
    }

    /// Adds (or updates) a server plane, discovering `GET /v1/auth/config` if not already supplied.
    @discardableResult
    func addServer(origin rawOrigin: String, authConfig supplied: AuthConfig? = nil) async throws -> ServerSummary {
        guard let canonical = ServerId.canonicalOrigin(rawOrigin),
            let serverId = ServerId.fromOrigin(canonical, defaultCloudOrigin: defaultCloudOrigin),
            let url = URL(string: canonical)
        else {
            throw ServerDiscoveryError(String(localized: "Enter a valid HTTPS server URL."))
        }
        let config: AuthConfig
        if let supplied {
            config = supplied
        } else {
            config = try await AuthConfigDiscovery(defaultCloudOrigin: defaultCloudOrigin).fetchServerConfig(canonical)
                .config
        }
        if let existing = planesById[serverId] {
            existing.applyAuthConfig(config)
            persistedEntries[serverId] = PersistedServerEntry(
                serverId: serverId,
                origin: canonical,
                serverName: config.serverName,
                iconUrl: config.iconUrl,
                authConfig: config,
                addedAtEpochMs: persistedEntries[serverId]?.addedAtEpochMs ?? nowEpochMs()
            )
            persist()
            syncSnapshot()
            return existing.summary
        }
        let plane = makePlane(serverId: serverId, origin: url, authConfig: config)
        planesById[serverId] = plane
        if !orderedIds.contains(serverId) { orderedIds.append(serverId) }
        persistedEntries[serverId] = PersistedServerEntry(
            serverId: serverId,
            origin: canonical,
            serverName: config.serverName,
            iconUrl: config.iconUrl,
            authConfig: config,
            addedAtEpochMs: nowEpochMs()
        )
        persist()
        await plane.load()
        syncSnapshot()
        return plane.summary
    }

    /// Convenience helper: discovers `urlOrEmail`, registers the server plane, and marks it active.
    @discardableResult
    func setServer(_ urlOrEmail: String) async throws -> ServerSummary {
        let discovered = try await discoverServer(urlOrEmail)
        let summary = try await addServer(origin: discovered.origin, authConfig: discovered.config)
        setActiveServer(summary.serverId)
        return summary
    }

    func setActiveServer(_ serverId: ServerId) {
        guard planesById[serverId] != nil else { return }
        activeServerId = serverId
        persist()
        syncSnapshot()
    }

    /// Removes a self-hosted server plane, wiping all credentials, device keys, relay caches, and paired hosts for it.
    func removeServer(_ serverId: ServerId) async {
        guard !serverId.isCloud, let plane = planesById[serverId] else { return }
        await plane.tearDownAndClear()
        planesById.removeValue(forKey: serverId)
        orderedIds.removeAll { $0 == serverId }
        persistedEntries.removeValue(forKey: serverId)
        if activeServerId == serverId {
            activeServerId = .cloud
        }
        persist()
        syncSnapshot()
    }

    /// Removes every custom self-hosted server and resets the active server back to Sikemux Cloud.
    func resetToCloud() async {
        let customIds = orderedIds.filter { !$0.isCloud }
        for id in customIds {
            await removeServer(id)
        }
        activeServerId = .cloud
        persist()
        syncSnapshot()
    }

    /// Launches direct OIDC PKCE sign-in on the specified server plane.
    @discardableResult
    func signInOidc(serverId: ServerId, prompt: String? = nil) async throws -> OidcSession {
        let plane = plane(forServerId: serverId)
        let session = try await plane.signInOidc(prompt: prompt)
        setActiveServer(serverId)
        ShareExtension.signIn()
        if plane.pushEnabled {
            try? await Notify.shared.syncPushToken()
        }
        syncSnapshot()
        return session
    }

    func signOut(serverId: ServerId) async throws {
        let plane = plane(forServerId: serverId)
        try await plane.signOut()
        syncSnapshot()
    }

    func signOutHere(serverId: ServerId, confirmed: Bool = false) async {
        let plane = plane(forServerId: serverId)
        await plane.signOutHere(confirmed: confirmed)
        syncSnapshot()
    }

    func foregroundAll() {
        for plane in planes { plane.foreground() }
    }

    func backgroundAll() {
        for plane in planes { plane.background() }
    }

    func networkBackAll() {
        for plane in planes where !plane.isCloud { plane.networkBack() }
    }

    func retryAllHosts() {
        for plane in planes where plane.isSignedIn { plane.retryHosts() }
    }

    func retryRegistration(serverId: ServerId) {
        plane(forServerId: serverId).retryRegistration()
    }

    func goOfflineAll() {
        for plane in planes { plane.identity.goOffline() }
    }

    // MARK: - Routing Lookups

    func plane(forServerId serverId: ServerId) -> ServerPlane {
        planesById[serverId] ?? cloudPlane
    }

    func serverId(forHost core: String) -> ServerId {
        if let paired = Hub.shared.device(core) {
            return paired.owningServerId
        }
        for plane in planes where plane.hosts.contains(where: { $0.key == core }) {
            return plane.serverId
        }
        return .cloud
    }

    func plane(forHost core: String) -> ServerPlane {
        plane(forServerId: serverId(forHost: core))
    }

    func plane(forOrigin origin: String?) -> ServerPlane {
        guard let origin,
            let serverId = ServerId.fromOrigin(origin, defaultCloudOrigin: defaultCloudOrigin),
            let found = planesById[serverId]
        else { return activePlane }
        return found
    }

    /// Recomputes `servers`, `allHosts`, `hasSignedInServer`, and feeds non-Cloud hosts to `AccountHosts`.
    func syncSnapshot() {
        recompute()
        let external = planes.filter { !$0.isCloud }.flatMap(\.hosts)
        AccountHosts.shared.setExternalHosts(external)
        if hasSignedInServer {
            ShareExtension.signIn()
        }
    }

    // MARK: - Persistence & Internal Helpers

    private func ensureCloudPlane() {
        if planesById[.cloud] == nil {
            let url = URL(string: defaultCloudOrigin) ?? Config.apiUrl
            let plane = makePlane(serverId: .cloud, origin: url, authConfig: nil)
            planesById[.cloud] = plane
            if !orderedIds.contains(.cloud) { orderedIds.insert(.cloud, at: 0) }
            if persistedEntries[.cloud] == nil {
                persistedEntries[.cloud] = PersistedServerEntry(
                    serverId: .cloud,
                    origin: defaultCloudOrigin,
                    serverName: "Sikemux Cloud",
                    iconUrl: nil,
                    authConfig: nil,
                    addedAtEpochMs: nowEpochMs()
                )
            }
        }
    }

    private func makePlane(serverId: ServerId, origin: URL, authConfig: AuthConfig?) -> ServerPlane {
        let plane = ServerPlane(serverId: serverId, origin: origin, authConfig: authConfig)
        plane.onChange = { [weak self] in
            self?.syncSnapshot()
        }
        return plane
    }

    private func recompute() {
        var summaries: [ServerSummary] = []
        var mergedHosts: [ServerHostEntry] = []
        var seenHostKeys = Set<String>()
        var anySignedIn = false
        for id in orderedIds {
            guard let plane = planesById[id] else { continue }
            summaries.append(plane.summary)
            if plane.isSignedIn { anySignedIn = true }
            for host in plane.hosts where seenHostKeys.insert(host.key).inserted {
                mergedHosts.append(
                    ServerHostEntry(serverId: plane.serverId, serverName: plane.displayName, device: host)
                )
            }
        }
        servers = summaries
        allHosts = mergedHosts
        hasSignedInServer = anySignedIn
    }

    private func restorePersisted() {
        guard FileManager.default.fileExists(atPath: storageFile.path) else {
            persist()
            return
        }
        do {
            let data = try Data(contentsOf: storageFile)
            let doc = try JSONDecoder().decode(PersistedServersDocument.self, from: data)
            for entry in doc.entries {
                guard let canonical = ServerId.canonicalOrigin(entry.origin),
                    let url = URL(string: canonical)
                else { continue }
                persistedEntries[entry.serverId] = entry
                if entry.serverId.isCloud {
                    if let config = entry.authConfig {
                        cloudPlane.applyAuthConfig(config)
                    }
                    continue
                }
                if planesById[entry.serverId] == nil {
                    planesById[entry.serverId] = makePlane(
                        serverId: entry.serverId, origin: url, authConfig: entry.authConfig)
                }
                if !orderedIds.contains(entry.serverId) {
                    orderedIds.append(entry.serverId)
                }
            }
            if planesById[doc.activeServerId] != nil {
                activeServerId = doc.activeServerId
            }
        } catch {
            registryLog.error("could not read saved servers list: \(error, privacy: .public)")
        }
    }

    private func persist() {
        let entries = orderedIds.compactMap { id -> PersistedServerEntry? in
            if let kept = persistedEntries[id] { return kept }
            guard let plane = planesById[id] else { return nil }
            return PersistedServerEntry(
                serverId: id,
                origin: plane.origin.absoluteString,
                serverName: plane.authConfig?.serverName,
                iconUrl: plane.authConfig?.iconUrl,
                authConfig: plane.authConfig,
                addedAtEpochMs: nowEpochMs()
            )
        }
        let doc = PersistedServersDocument(version: 1, activeServerId: activeServerId, entries: entries)
        do {
            try JSONEncoder().encode(doc).write(to: storageFile, options: .atomic)
        } catch {
            registryLog.error("could not save servers list: \(error, privacy: .public)")
        }
    }

    private func nowEpochMs() -> Int64 {
        Int64(Date().timeIntervalSince1970 * 1000)
    }
}
