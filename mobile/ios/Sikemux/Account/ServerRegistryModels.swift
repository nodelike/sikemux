import Foundation
import OSLog

let serverRegistryLog = Logger(subsystem: "com.nodelike.sikemux", category: "servers")

/// Persisted metadata for one configured Sikemux server plane.
struct PersistedServerEntry: Codable, Equatable, Sendable {
    var serverId: ServerId
    var origin: String
    var serverName: String?
    var iconUrl: String?
    var authConfig: AuthConfig?
    var addedAtEpochMs: Int64
}

struct PersistedServersDocument: Codable {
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
    /// The server stopped taking the session; the person has not signed out.
    let isExpired: Bool
    let userId: String?
    let userDisplayName: String?
    let status: AccountStatus?
    /// Why the last read of its hosts failed, while it has.
    let hostsProblem: String?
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
