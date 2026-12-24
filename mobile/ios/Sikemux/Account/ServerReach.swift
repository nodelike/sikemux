import SwiftUI

/// How a server is doing, as the person needs to know it.
enum ServerReach: String, Codable, Sendable {
    case connected, connecting, unreachable, authExpired, pendingApproval, signedOut
}

extension ServerSummary {
    var reach: ServerReach {
        if isExpired { return .authExpired }
        guard isSignedIn else { return .signedOut }
        switch status {
        case nil, .registering: return .connecting
        case .registered: return hostsProblem == nil ? .connected : .unreachable
        case .pendingApproval: return .pendingApproval
        case .failed, .deleting: return .unreachable
        }
    }

    /// Only an admin or the person themselves can put it right, so waiting is no use.
    var needsSomeone: Bool { reach == .authExpired || reach == .pendingApproval }

    /// The server answered and said no, so the person needs its words rather than a hint about the network.
    private var refusal: String? {
        if case .failed(let problem, retrying: false) = status { return problem }
        return nil
    }

    @MainActor
    var statusLine: String {
        switch reach {
        case .connected:
            let orgs = ServerOrg.of(serverId).count
            var parts = [String(localized: "Connected")]
            if orgs > 0 { parts.append(orgs == 1 ? String(localized: "1 org") : String(localized: "\(orgs) orgs")) }
            if hostCount > 0 {
                parts.append(hostCount == 1 ? String(localized: "1 host") : String(localized: "\(hostCount) hosts"))
            }
            return parts.joined(separator: " · ")
        case .connecting: return String(localized: "Connecting…")
        case .unreachable:
            if let refusal { return refusal }
            return isCloud
                ? String(localized: "Offline · check your connection") : String(localized: "Offline · connect VPN")
        case .authExpired: return String(localized: "Sign-in expired")
        case .pendingApproval: return String(localized: "Waiting for an admin to approve you")
        case .signedOut: return String(localized: "Signed out")
        }
    }
}

extension ServerRegistry {
    /// The servers to list: Sikemux Cloud first, unless signed out of it, then the rest by name.
    var listed: [ServerSummary] {
        _ = servers
        return planes.map(\.summary)
            .filter { !$0.isCloud || $0.isSignedIn }
            .sorted {
                if $0.isCloud != $1.isCloud { return $0.isCloud }
                return $0.displayName.localizedStandardCompare($1.displayName) == .orderedAscending
            }
    }

    func summary(_ id: ServerId) -> ServerSummary? { listed.first { $0.id == id } }
}

/// An org whose projects are on one of a server's hosts.
struct ServerOrg: Identifiable, Hashable {
    let id: String
    let name: String
    let logo: String?

    @MainActor
    static func of(_ server: ServerId) -> [ServerOrg] {
        var found: [String: ServerOrg] = [:]
        for device in Hub.shared.devices where device.owningServerId == server {
            for project in Hub.shared.live(device.core).view?.workspace.projects ?? [] {
                guard let org = project.shared, found[org.org] == nil else { continue }
                found[org.org] = ServerOrg(id: org.org, name: org.name, logo: org.logo)
            }
        }
        return found.values.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }
}

/// How a server signs people in, named and drawn.
struct ServerProvider {
    let name: String
    /// Nil when Sikemux has no logo for it.
    let mark: IconDef?

    init(kind: OidcProviderKind?, label: String?) {
        let label = label?.trimmed ?? ""
        switch kind {
        case .microsoft: (name, mark) = ("Microsoft", BrandMarks.microsoft)
        case .google: (name, mark) = ("Google", BrandMarks.google)
        case .okta: (name, mark) = ("Okta", nil)
        default: (name, mark) = (label.isEmpty ? "SSO" : label, nil)
        }
    }

    init?(_ config: AuthConfig?) {
        guard let oidc = config?.oidc, config?.effectiveAuthMode == .oidc else { return nil }
        self.init(kind: oidc.providerKind, label: oidc.label)
    }
}
