import Foundation
import OSLog
import Observation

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

    /// The server last signed in to, or another one once the person has left that.
    var activePlane: ServerPlane {
        let chosen = plane(forServerId: activeServerId)
        return chosen.isSignedIn ? chosen : planes.first(where: \.isSignedIn) ?? chosen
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

    var allIdentities: [Identity] { planes.map(\.identity) }
    var allNetworks: [Network] { planes.map(\.network) }

    // MARK: - Discovery & Invite Helpers

    /// Discovers a Sikemux server from either a URL (`https://sikemux.example.com`) or work email (`sam@example.com`).
    func discoverServer(_ urlOrEmail: String) async throws -> DiscoveredServer {
        #if DEBUG
            if let servers = ShowcaseServers.current { return try servers.found(urlOrEmail) }
        #endif
        return try await AuthConfigDiscovery(defaultCloudOrigin: defaultCloudOrigin).discover(urlOrEmail)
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
        #if DEBUG
            if let servers = ShowcaseServers.current { return await servers.fill(self) }
        #endif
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
        let found: DiscoveredServer
        if let supplied {
            guard let origin = ServerId.canonicalOrigin(rawOrigin),
                let id = ServerId.fromOrigin(origin, defaultCloudOrigin: defaultCloudOrigin)
            else { throw ServerDiscoveryError(String(localized: "Enter a valid HTTPS server URL.")) }
            found = DiscoveredServer(origin: origin, serverId: id, config: supplied)
        } else {
            found = try await AuthConfigDiscovery(defaultCloudOrigin: defaultCloudOrigin).fetchServerConfig(rawOrigin)
        }
        guard let url = URL(string: found.origin) else {
            throw ServerDiscoveryError(String(localized: "Enter a valid HTTPS server URL."))
        }
        let (canonical, serverId, config) = (found.origin, found.serverId, found.config)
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
        for id in orderedIds where !id.isCloud {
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
        try await plane(forServerId: serverId).signOut()
        syncSnapshot()
    }

    func signOutHere(serverId: ServerId, confirmed: Bool = false) async {
        await plane(forServerId: serverId).signOutHere(confirmed: confirmed)
        syncSnapshot()
    }

    func foregroundAll() { for plane in planes { plane.foreground() } }
    func backgroundAll() { for plane in planes { plane.background() } }
    func networkBackAll() { for plane in planes where !plane.isCloud { plane.networkBack() } }
    func retryAllHosts() { for plane in planes where plane.isSignedIn { plane.retryHosts() } }
    func retryRegistration(serverId: ServerId) { plane(forServerId: serverId).retryRegistration() }
    func goOfflineAll() { for plane in planes { plane.identity.goOffline() } }

    // MARK: - Routing Lookups

    func plane(forServerId serverId: ServerId) -> ServerPlane {
        planesById[serverId] ?? cloudPlane
    }

    func serverId(forHost core: String) -> ServerId {
        if let paired = Hub.shared.device(core) { return paired.owningServerId }
        for plane in planes where plane.hosts.contains(where: { $0.key == core }) {
            return plane.serverId
        }
        return .cloud
    }

    func plane(forHost core: String) -> ServerPlane {
        plane(forServerId: serverId(forHost: core))
    }

    private static let cloudWebOrigins: Set<String> = [
        "https://app.sikemux.com",
        "https://sikemux.com",
        "https://www.sikemux.com",
    ]

    func plane(forOrigin origin: String?) -> ServerPlane {
        guard let origin, let canonical = ServerId.canonicalOrigin(origin) else {
            return activePlane
        }
        if let serverId = ServerId.fromOrigin(canonical, defaultCloudOrigin: defaultCloudOrigin),
            let found = planesById[serverId]
        {
            return found
        }
        if let matchedAppOrigin = planes.first(where: { plane in
            plane.authConfig?.appOrigin.flatMap(ServerId.canonicalOrigin) == canonical
        }) {
            return matchedAppOrigin
        }
        if Self.cloudWebOrigins.contains(canonical) {
            return cloudPlane
        }
        return activePlane
    }

    /// Recomputes `servers`, `allHosts`, `hasSignedInServer`, and feeds non-Cloud hosts to `AccountHosts`.
    func syncSnapshot() {
        recompute()
        AccountHosts.shared.setExternalHosts(of: planes.filter { !$0.isCloud })
        if hasSignedInServer { ShareExtension.signIn() }
    }

    // MARK: - Persistence & Internal Helpers

    private func ensureCloudPlane() {
        guard planesById[.cloud] == nil else { return }
        let url = URL(string: defaultCloudOrigin) ?? Config.apiUrl
        planesById[.cloud] = makePlane(serverId: .cloud, origin: url, authConfig: nil)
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

    private func makePlane(serverId: ServerId, origin: URL, authConfig: AuthConfig?) -> ServerPlane {
        let plane = ServerPlane(serverId: serverId, origin: origin, authConfig: authConfig)
        plane.onChange = { [weak self] in self?.syncSnapshot() }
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
            if plane.hasAccount { anySignedIn = true }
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
            let doc = try JSONDecoder().decode(PersistedServersDocument.self, from: Data(contentsOf: storageFile))
            for entry in doc.entries {
                guard let canonical = ServerId.canonicalOrigin(entry.origin),
                    let url = URL(string: canonical)
                else { continue }
                persistedEntries[entry.serverId] = entry
                if entry.serverId.isCloud {
                    if let config = entry.authConfig { cloudPlane.applyAuthConfig(config) }
                    continue
                }
                if planesById[entry.serverId] == nil {
                    planesById[entry.serverId] = makePlane(
                        serverId: entry.serverId, origin: url, authConfig: entry.authConfig)
                }
                if !orderedIds.contains(entry.serverId) { orderedIds.append(entry.serverId) }
            }
            if planesById[doc.activeServerId] != nil { activeServerId = doc.activeServerId }
        } catch {
            serverRegistryLog.error("could not read saved servers list: \(error, privacy: .public)")
        }
    }

    private func persist() {
        #if DEBUG
            if ShowcaseServers.current != nil { return }
        #endif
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
            serverRegistryLog.error("could not save servers list: \(error, privacy: .public)")
        }
    }

    private func nowEpochMs() -> Int64 {
        Int64(Date().timeIntervalSince1970 * 1000)
    }
}
