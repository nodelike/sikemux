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
