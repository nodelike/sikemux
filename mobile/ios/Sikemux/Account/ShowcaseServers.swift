#if DEBUG
    import Foundation

    /// With `-SikemuxShowcase` and `-SikemuxShowcaseServers <file>`, the phone is signed in to the servers the file
    /// lists, in the states it gives them, and looking one up is answered from it. The files are in
    /// `mobile/showcase/servers/`.
    struct ShowcaseServers: Decodable, Sendable {
        struct Found: Decodable, Sendable {
            let origin: String
            let name: String
            let icon: String?
            let provider: OidcProviderKind

            var config: AuthConfig {
                AuthConfig(
                    serverName: name, iconUrl: icon, provider: .oidc, authMode: .oidc, apiOrigin: origin,
                    oidc: OidcAuthConfig(providerKind: provider, label: provider.rawValue.capitalized),
                    push: PushConfig(mode: .none, relayAllowed: false))
            }
        }

        struct Host: Decodable, Sendable {
            struct Project: Decodable, Sendable {
                let name: String
                let orgProject: OrgProjectLink?
                let spaceHome: Bool?
            }

            let core: String
            let name: String
            let projects: [Project]
            let spaces: [SpaceInfo]?

            var device: WireDevice {
                WireDevice(key: core, role: .host, name: name, platform: .linux, createdAt: "2026-11-01T09:00:00.000Z")
            }
        }

        struct Server: Decodable, Sendable {
            let origin: String
            let name: String?
            let icon: String?
            let provider: OidcProviderKind?
            let state: ServerReach
            /// Nil for the pretend Mac the showcase already has.
            let hosts: [Host?]

            private enum CodingKeys: CodingKey { case origin, name, icon, provider, state, hosts }

            private struct Entry: Decodable {
                let host: Host?

                init(from decoder: Decoder) throws {
                    host = try? Host(from: decoder)
                }
            }

            init(from decoder: Decoder) throws {
                let c = try decoder.container(keyedBy: CodingKeys.self)
                origin = try c.decode(String.self, forKey: .origin)
                name = try c.decodeIfPresent(String.self, forKey: .name)
                icon = try c.decodeIfPresent(String.self, forKey: .icon)
                provider = try c.decodeIfPresent(OidcProviderKind.self, forKey: .provider)
                state = try c.decode(ServerReach.self, forKey: .state)
                hosts = try c.decode([Entry].self, forKey: .hosts).map(\.host)
            }

            var isCloud: Bool { origin == "cloud" }
        }

        let signedOut: Bool
        let servers: [Server]
        let discover: [String: Found]

        static let current: ShowcaseServers? = Showcase.argument("-SikemuxShowcaseServers").flatMap { path in
            do {
                return try JSONDecoder().decode(
                    ShowcaseServers.self, from: Data(contentsOf: URL(fileURLWithPath: path)))
            } catch {
                print("sikemux: the showcase servers file \(path) could not be read: \(error)")
                return nil
            }
        }

        var cloud: Server? { servers.first(where: \.isCloud) }

        func server(of core: String) -> Server? {
            servers.first { $0.hosts.contains { $0?.core == core } }
        }

        func found(_ typed: String) throws -> DiscoveredServer {
            let typed = typed.trimmed.lowercased()
            let origin = ServerInviteLink.parse(typed)?.origin ?? ServerId.canonicalOrigin(typed)
            let domain = typed.split(separator: "@").last.map(String.init) ?? typed
            guard let found = discover[domain] ?? discover.values.first(where: { $0.origin == origin }),
                let id = ServerId.fromOrigin(found.origin)
            else { throw ServerDiscoveryError("No Sikemux server found for \(domain).", statusCode: 404) }
            return DiscoveredServer(origin: found.origin, serverId: id, config: found.config)
        }

        /// The pretend Mac, when a server has it, and a paired host for each one the file makes up.
        func paired(main: [PairedDevice]) -> [PairedDevice] {
            servers.filter { $0.state != .signedOut }.flatMap { server in
                server.hosts.flatMap { host -> [PairedDevice] in
                    guard let host else { return main }
                    var device = PairedDevice(core: host.core, access: .full, pairedAt: main.first?.pairedAt ?? 0)
                    device.name = host.name
                    device.lastSeen = main.first?.lastSeen
                    device.serverId = ServerId.fromOrigin(server.origin)?.rawValue
                    return [device]
                }
            }
        }

        /// What a made-up host shows: the pretend Mac's own view with the host's projects and nothing running.
        func view(of core: String, from main: String) -> String? {
            guard let host = servers.flatMap(\.hosts).compactMap({ $0 }).first(where: { $0.core == core }),
                var view = (try? JSONSerialization.jsonObject(with: Data(main.utf8))) as? [String: Any],
                var workspace = view["workspace"] as? [String: Any]
            else { return nil }
            workspace["projects"] = host.projects.map { project -> [String: Any] in
                var made: [String: Any] = [
                    "id": "p-\(project.name)", "name": project.name, "path": "/home/dev/\(project.name)",
                    "agents": 0,
                ]
                if let link = project.orgProject { made["orgProject"] = json(link) }
                if let home = project.spaceHome { made["spaceHome"] = home }
                return made
            }
            workspace["spaces"] = (host.spaces ?? []).compactMap(json)
            workspace["agents"] = [Any]()
            view["workspace"] = workspace
            for list in ["calls", "sessions", "chats", "attentions", "recent"] { view[list] = [Any]() }
            let empty = [String: Any]()
            view["inbox"] = [
                "items": [Any](), "working": 0, "away": false, "agentMessages": empty, "remoteAgents": [Any](),
                "agents": [Any](), "projects": empty, "needs": empty,
            ]
            return (try? JSONSerialization.data(withJSONObject: view)).map { String(decoding: $0, as: UTF8.self) }
        }

        private func json(_ value: some Encodable) -> Any? {
            (try? JSONEncoder().encode(value)).flatMap { try? JSONSerialization.jsonObject(with: $0) }
        }

        /// Adds the file's servers to the registry and keeps the last view of the hosts that will not answer.
        @MainActor
        func fill(_ registry: ServerRegistry) async {
            for server in servers where !server.isCloud {
                let found = Found(
                    origin: server.origin, name: server.name ?? server.origin, icon: server.icon,
                    provider: server.provider ?? .oidc)
                guard let added = try? await registry.addServer(origin: server.origin, authConfig: found.config) else {
                    continue
                }
                registry.plane(forServerId: added.id).pretend(
                    server.state, hosts: server.hosts.compactMap { $0?.device })
                guard server.state != .connected, let main = Showcase.current?.view else { continue }
                for host in server.hosts.compactMap({ $0 }) {
                    guard let text = view(of: host.core, from: main),
                        let view = try? JSONDecoder().decode(DeviceView.self, from: Data(text.utf8))
                    else { continue }
                    KeptView.shared.save(host.core, view: view)
                }
            }
            KeptView.shared.flush()
        }

        /// How a server answers this phone registering: as the file says, or gladly when the file has it signed out.
        @MainActor
        func answer(_ plane: ServerPlane) -> Task<Void, Never> {
            Task {
                try? await Task.sleep(for: .seconds(1))
                let server = servers.first { ServerId.fromOrigin($0.origin) == plane.serverId }
                let state = server?.state ?? .connected
                let out = state == .signedOut || state == .authExpired
                plane.pretend(out ? .connected : state, hosts: server?.hosts.compactMap { $0?.device } ?? [])
            }
        }
    }

    extension ServerPlane {
        fileprivate func pretend(_ reach: ServerReach, hosts: [WireDevice]) {
            let signedIn = reach != .signedOut && reach != .authExpired
            oidc?.pretend(reach == .signedOut ? nil : .showcase(expired: !signedIn))
            currentUserId = signedIn ? "showcase" : nil
            registered = reach == .connected || reach == .unreachable
            registering = false
            selfHostedStatus = AccountStatus(showcase: reach)
            selfHostedHosts = reach == .signedOut ? [] : hosts
            selfHostedHostsLoaded = true
            selfHostedHostsProblem = reach == .unreachable ? AccountAPI.offline : nil
            onChange?()
        }
    }

    extension AccountStatus {
        init?(showcase reach: ServerReach) {
            switch reach {
            case .connected, .unreachable: self = .registered
            case .connecting: self = .registering
            case .pendingApproval: self = .pendingApproval(message: "")
            case .authExpired, .signedOut: return nil
            }
        }
    }

    extension OidcSession {
        static func showcase(expired: Bool = false) -> OidcSession {
            OidcSession(
                accessToken: "", refreshToken: nil, expiresAtEpochSeconds: nil,
                user: OidcUser(id: "showcase", email: nil, name: Showcase.user.firstName, imageUrl: nil),
                providerLabel: nil, expired: expired ? true : nil)
        }
    }
#endif
