import SikemuxCore
import SwiftUI

extension DiscoveredServer {
    /// What the server calls itself, or its address when it has no name.
    var name: String {
        let name = config.serverName?.trimmed ?? ""
        return name.isEmpty ? host : name
    }

    var host: String { ServerId.host(of: origin) }

    var provider: ServerProvider? { ServerProvider(config) }
}

extension ServerRegistry {
    /// Adds a server and signs in to it. When the person turns back, a server added for this leaves again.
    func join(_ found: DiscoveredServer) async throws -> ServerSummary {
        let known = planes.contains { $0.serverId == found.serverId }
        let others = othersSignedIn(besides: found.serverId)
        try await addServer(origin: found.origin, authConfig: found.config)
        do {
            try await signInOidc(serverId: found.serverId)
        } catch {
            if !known { await removeServer(found.serverId) }
            throw error
        }
        Haptics.success()
        if known || others.isEmpty {
            Toasts.shared.show(String(localized: "Signed in to \(found.name)"))
        } else {
            let others = others.formatted(.list(type: .and))
            Toasts.shared.show(String(localized: "\(found.name) added. \(others) kept running."))
        }
        return plane(forServerId: found.serverId).summary
    }

    /// Signs in again to a server the phone already has.
    func signInAgain(_ id: ServerId) async {
        do {
            try await signInOidc(serverId: id)
            Haptics.success()
            Toasts.shared.show(String(localized: "Signed in to \(plane(forServerId: id).displayName)"))
        } catch is ProviderSignIn.Cancelled {
        } catch {
            Haptics.warning()
            Toasts.shared.show(problem(error), done: false)
        }
    }

    /// Tries a server that did not answer, saying so when it still does not.
    func retry(_ id: ServerId) async {
        await plane(forServerId: id).retry()
        guard summary(id)?.reach == .unreachable else { return }
        Toasts.shared.show(
            id.isCloud
                ? String(localized: "Still offline. It reconnects when your connection is back.")
                : String(localized: "Still offline. It reconnects when the VPN is back."),
            done: false)
    }

    /// The names of the other servers this phone is signed in to.
    func othersSignedIn(besides id: ServerId?) -> [String] {
        listed.filter { $0.isSignedIn && $0.id != id }.map(\.displayName)
    }

    /// "Sikemux Cloud stays signed in", for every server but `id`; nil when there is no other.
    func othersStay(besides id: ServerId?) -> String? {
        let others = othersSignedIn(besides: id)
        guard !others.isEmpty else { return nil }
        let names = others.formatted(.list(type: .and))
        return others.count == 1
            ? String(localized: "\(names) stays signed in") : String(localized: "\(names) stay signed in")
    }

    /// Whether the person already has a working session on a server, said out loud when they do.
    func alreadyIn(_ id: ServerId) -> Bool {
        guard let server = summary(id), server.isSignedIn else { return false }
        Toasts.shared.show(String(localized: "You're already signed in to \(server.displayName)"))
        return true
    }

    /// Handles a `sikemux://join[?server=<origin>]#<token>` link, routing strictly to a host on the matching server.
    func handleOrgJoin(_ result: OrgJoinLinkResult) {
        switch result {
        case .invalidServer:
            Haptics.warning()
            Toasts.shared.show(
                String(localized: "That organization invite points to an invalid server URL."),
                done: false
            )
        case .invalidToken:
            Haptics.warning()
            Toasts.shared.show(
                String(localized: "That organization invite link is missing a valid token."),
                done: false
            )
        case .valid(let invite):
            Task { @MainActor in
                await joinOrg(invite)
            }
        }
    }

    private func matchingPlane(for invite: OrgJoinInvite) -> ServerPlane? {
        if let exact = planes.first(where: { $0.serverId == invite.serverId }) {
            return exact
        }
        guard let origin = invite.serverOrigin else { return nil }
        return planes.first { plane in
            plane.authConfig?.appOrigin.flatMap(ServerId.canonicalOrigin) == origin
        }
    }

    private func joinOrg(_ invite: OrgJoinInvite) async {
        let matchedPlane = matchingPlane(for: invite)
        let targetServerId = matchedPlane?.serverId ?? invite.serverId
        let matchingHosts = Hub.shared.devices.filter { $0.owningServerId == targetServerId }
        let chosen =
            matchingHosts.first(where: { Hub.shared.hosts[$0.core]?.connection != nil })
            ?? matchingHosts.first

        guard let host = chosen else {
            if !targetServerId.isCloud, let origin = invite.serverOrigin {
                let signedIn = matchedPlane?.isSignedIn ?? false
                if !signedIn {
                    onInvite(ServerInvite(origin: origin, serverId: targetServerId, suggestedName: nil))
                    Toasts.shared.show(
                        String(
                            localized:
                                "Sign in to \(ServerId.host(of: origin)) and connect a host to join this organization."
                        ),
                        done: false
                    )
                } else {
                    let name = matchedPlane?.displayName ?? ServerId.host(of: origin)
                    Toasts.shared.show(
                        String(localized: "Connect a host on \(name) to join this organization."),
                        done: false
                    )
                }
            } else {
                Toasts.shared.show(
                    String(localized: "Connect a Sikemux host to join this organization."),
                    done: false
                )
            }
            return
        }

        let watch = Hub.shared.watch(host.core)
        defer { watch.cancel() }

        guard let connection = await waitForHostConnection(core: host.core) else {
            Haptics.warning()
            Toasts.shared.show(
                String(localized: "Couldn't reach \(host.displayName) to join this organization."),
                done: false
            )
            return
        }

        do {
            let joined = try await connection.call(
                PhoneCall.AccountJoinOrg.self,
                JoinOrgParams(
                    token: invite.token,
                    server: invite.rpcServerOrigin(targetServerId: targetServerId)
                )
            )
            Haptics.success()
            Toasts.shared.show(String(localized: "Joined \(joined.name)"))
        } catch {
            Haptics.warning()
            Toasts.shared.show(problem(error), done: false)
        }
    }

    private func waitForHostConnection(core: String) async -> Connection? {
        let live = Hub.shared.live(core)
        let deadline = ContinuousClock.now + .seconds(8)
        while ContinuousClock.now < deadline {
            if let connection = live.connection { return connection }
            if live.settled { return nil }
            try? await Task.sleep(for: .milliseconds(100))
        }
        return live.connection
    }
}

/// One line about a server on a bordered row.
struct ServerFact<Content: View>: View {
    @Environment(\.palette) private var palette
    @ViewBuilder var content: Content

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: Radius.row, style: .continuous)
        HStack(spacing: 10) { content }
            .font(Theme.ui(14.5))
            .foregroundStyle(palette.ink)
            .padding(.horizontal, 14)
            .frame(maxWidth: .infinity, minHeight: 46, alignment: .leading)
            .background(shape.fill(palette.raised))
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
            .accessibilityElement(children: .combine)
    }
}

/// The address a server answered from over a checked HTTPS connection.
struct VerifiedHost: View {
    @Environment(\.palette) private var palette
    let host: String

    var body: some View {
        ServerFact {
            IconView(icon: Icons.lock, size: 15).foregroundStyle(palette.live)
            Text(verbatim: host)
                .font(Theme.mono(13))
                .lineLimit(1)
                .minimumScaleFactor(0.8)
                .truncationMode(.middle)
                .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 5) {
                IconView(icon: Icons.check, size: 13)
                Text("Verified").font(Theme.ui(13, .medium))
            }
            .foregroundStyle(palette.live)
            .fixedSize()
        }
    }
}

/// A quiet button that is only its words.
struct WordButton: View {
    @Environment(\.palette) private var palette
    let title: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(phrase: title)
                .font(Theme.ui(15, .medium))
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, minHeight: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
    }
}
