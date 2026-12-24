import SwiftUI

/// What a server's link or QR code would add, asked once the server itself has answered. Nothing is added before the
/// person says so, and the server's own name is shown rather than anything the link says.
private struct ServerInviteSheet: View {
    @Environment(\.palette) private var palette
    let invite: ServerInvite
    let close: () -> Void
    @State private var found: DiscoveredServer?
    @State private var unreachable = false
    /// Why the server can't be used, when it did answer.
    @State private var refusal: String?
    @State private var busy = false
    @State private var problem: String?
    @State private var attempt = 0

    private var host: String { ServerId.host(of: invite.origin) }

    var body: some View {
        VStack(spacing: 12) {
            if let found { trust(found) } else if unreachable { offline } else { reading }
        }
        .padding(.bottom, 4)
        .environment(\.roomyControls, true)
        .task(id: attempt) { await read() }
    }

    private var reading: some View {
        VStack(spacing: 14) {
            ProgressView().tint(palette.secondary)
            Text("Looking up \(host)").font(Theme.ui(14)).foregroundStyle(palette.secondary)
        }
        .frame(maxWidth: .infinity, minHeight: 150)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private var offline: some View {
        LogoHeading(
            title: refusal == nil
                ? String(localized: "Can't reach \(host)") : String(localized: "Can't connect to \(host)"),
            detail: refusal ?? String(localized: "Connect your VPN, then try again.")
        ) { PromptGlyph(icon: Icons.unlink, small: true) }
        ActionButton("Try again", kind: .primary) {
            unreachable = false
            refusal = nil
            attempt += 1
        }
        WordButton(title: "Cancel", action: close)
    }

    @ViewBuilder
    private func trust(_ server: DiscoveredServer) -> some View {
        LogoHeading(
            title: String(localized: "Connect to \(server.name)?"),
            detail: String(localized: "Adds \(server.name)'s own Sikemux server")
        ) { LogoTile(name: server.name, address: server.config.iconUrl, size: 48) }
        VerifiedHost(host: server.host)
        if let provider = server.provider {
            ServerFact {
                IconView(icon: provider.mark ?? Icons.key, size: 16)
                Text("Signs in with \(provider.name)")
            }
            if let problem { ProblemLine(text: problem, centred: true) }
            ActionButton(
                String(localized: "Continue to \(server.name)"), kind: .primary, busy: busy, action: { join(server) })
        } else {
            Text("This server's sign-in isn't set up. Ask your admin.")
                .font(Theme.ui(14))
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity)
                .multilineTextAlignment(.center)
        }
        WordButton(title: "Cancel", action: close).disabled(busy)
    }

    private func read() async {
        do {
            let server = try await ServerRegistry.shared.discoverServer(invite.origin)
            // The address can turn out to be another name for a server the phone knows.
            if ServerRegistry.shared.alreadyIn(server.serverId) { return close() }
            if server.serverId.isCloud {
                close()
                return Router.shared.open(.signIn())
            }
            found = server
        } catch {
            guard !Task.isCancelled else { return }
            if let error = error as? ServerDiscoveryError, error.refused { refusal = error.message }
            unreachable = true
        }
    }

    private func join(_ server: DiscoveredServer) {
        busy = true
        problem = nil
        Task {
            defer { busy = false }
            do {
                _ = try await ServerRegistry.shared.join(server)
                close()
            } catch is ProviderSignIn.Cancelled {
            } catch {
                problem = Sikemux.problem(error)
            }
        }
    }
}

private struct InviteHost: ViewModifier {
    /// The app is past its loading and its lock, so a question may come up over it.
    let ready: Bool
    @State private var invite: ServerInvite?
    @State private var shown = false

    func body(content: Content) -> some View {
        let registry = ServerRegistry.shared
        content
            .sheet(shown: $shown) {
                if let invite {
                    ServerInviteSheet(invite: invite) { shown = false }.id(invite.origin)
                }
            }
            .onChange(of: ready ? registry.pendingInvite : nil, initial: true) { _, waiting in
                guard let waiting else { return }
                registry.dismissPendingInvite()
                if registry.alreadyIn(waiting.serverId) { return }
                if waiting.serverId.isCloud { return Router.shared.open(.signIn()) }
                invite = waiting
                shown = true
            }
    }
}

extension View {
    /// Where a server's invite asks to be trusted; the root does this once.
    func asksAboutInvites(when ready: Bool) -> some View { modifier(InviteHost(ready: ready)) }
}
