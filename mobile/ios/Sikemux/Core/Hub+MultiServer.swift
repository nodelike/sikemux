import Foundation

/// Resolves per-server device identity and relay directory planes for `Hub` without coupling Core to Account.
@MainActor
protocol ServerDeviceResolver: AnyObject {
    func identity(for serverId: ServerId) -> Identity
    func network(for serverId: ServerId) -> Network
    var allIdentities: [Identity] { get }
    var allNetworks: [Network] { get }
}

extension Hub {
    func serverId(for core: String) -> ServerId {
        device(core)?.owningServerId ?? .cloud
    }

    func identity(for core: String) -> Identity {
        deviceResolver?.identity(for: serverId(for: core)) ?? Identity.shared
    }

    var allIdentities: [Identity] {
        deviceResolver?.allIdentities ?? [Identity.shared]
    }

    var allNetworks: [Network] {
        deviceResolver?.allNetworks ?? [Network.shared]
    }

    /// The server's endpoint may only be torn down when no host on that same server plane is live or probing.
    func canRefreshEndpoint(for serverId: ServerId, excluding: Set<String> = []) -> Bool {
        !hosts.values.contains {
            !excluding.contains($0.core)
                && self.serverId(for: $0.core) == serverId
                && ($0.status == .open || $0.probing)
        }
    }

    func refreshIdleEndpoint(for core: String) {
        let owner = serverId(for: core)
        if canRefreshEndpoint(for: owner, excluding: [core]) {
            identity(for: core).refreshDevice()
        }
    }

    func refreshIdleEndpoints(for cores: [String], excluding: Set<String>) {
        for server in Set(cores.map { serverId(for: $0) }) {
            if canRefreshEndpoint(for: server, excluding: excluding) {
                (deviceResolver?.identity(for: server) ?? Identity.shared).refreshDevice()
            }
        }
    }
}
