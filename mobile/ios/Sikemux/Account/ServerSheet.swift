import SwiftUI

/// One server: the orgs, sign-in and hosts it holds, and what can be done about it. Leaving or removing it asks first,
/// in the same sheet.
struct ServerSheet: View {
    private enum Step { case about, signingOut, removing }

    let server: ServerSummary
    let close: () -> Void
    @State private var step = Step.about

    var body: some View {
        VStack(spacing: 14) {
            switch step {
            case .about:
                ServerAbout(
                    server: server, close: close, onSignOut: { step = .signingOut }, onRemove: { step = .removing })
            case .signingOut: SignOutOfServer(server: server, close: close)
            case .removing: RemoveServer(server: server, close: close)
            }
        }
        .padding(.bottom, 4)
    }
}

private struct ServerAbout: View {
    @Environment(\.palette) private var palette
    @Environment(\.openURL) private var openURL
    let server: ServerSummary
    let close: () -> Void
    let onSignOut: () -> Void
    let onRemove: () -> Void

    private var plane: ServerPlane { ServerRegistry.shared.plane(forServerId: server.id) }

    var body: some View {
        let reach = server.reach
        VStack(spacing: 14) {
            LogoHeading(title: server.displayName, detail: ServerId.host(of: server.origin), mono: true) {
                ServerLogo(server: server, size: 48)
            }
            if reach != .connected {
                HStack(alignment: .firstTextBaseline, spacing: 0) {
                    ServerStatusLine(server: server)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 2)
            }
            if reach == .unreachable, !server.isCloud {
                Text(
                    "\(server.displayName) can't be reached from this network. Connect its VPN and it comes back by itself."
                )
                .font(Theme.ui(14))
                .lineSpacing(2)
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 2)
            }
            facts
            actions(reach)
        }
    }

    // MARK: - What it holds

    private var facts: some View {
        let hosts = plane.hosts.map(\.name)
        let provider = server.isCloud ? nil : ServerProvider(plane.authConfig)
        return InsetCard {
            ForEach(ServerOrg.of(server.id)) { org in
                fact {
                    OrgTile(org: org, server: server.isCloud ? nil : server, size: 18)
                    Text(verbatim: org.name).font(Theme.ui(14.5, .medium)).lineLimit(1)
                    Spacer(minLength: 8)
                    if server.reach == .connected {
                        ReachMark(reach: .connected)
                        Text("Active").foregroundStyle(palette.secondary)
                    }
                }
                InsetDivider(inset: 0)
            }
            if let provider {
                fact {
                    key("Sign-in")
                    if let mark = provider.mark { IconView(icon: mark, size: 15) }
                    Text(verbatim: provider.name)
                }
                InsetDivider(inset: 0)
            }
            fact {
                key("Hosts")
                Text(verbatim: hosts.isEmpty ? String(localized: "None yet") : hosts.formatted(.list(type: .and)))
                    .foregroundStyle(hosts.isEmpty ? palette.tertiary : palette.ink)
                    .lineLimit(2)
            }
        }
    }

    private func fact<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        HStack(spacing: 9) { content() }
            .font(Theme.ui(14.5))
            .foregroundStyle(palette.ink)
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, minHeight: 42, alignment: .leading)
            .accessibilityElement(children: .combine)
    }

    private func key(_ text: LocalizedStringKey) -> some View {
        Text(text).foregroundStyle(palette.tertiary).frame(width: 70, alignment: .leading)
    }

    // MARK: - What can be done

    @ViewBuilder
    private func actions(_ reach: ServerReach) -> some View {
        VStack(spacing: 0) {
            if !server.isCloud, reach == .authExpired || reach == .signedOut {
                SheetAction(icon: Icons.key, title: "Sign in again") {
                    close()
                    Task { await ServerRegistry.shared.signInAgain(server.id) }
                }
                Hairline(color: palette.border)
            }
            if reach == .unreachable {
                SheetAction(icon: Icons.refresh, title: "Retry") {
                    close()
                    Task { await ServerRegistry.shared.retry(server.id) }
                }
                Hairline(color: palette.border)
            }
            SheetAction(icon: Icons.external, title: "Open web console") {
                if let console = server.isCloud
                    ? URL(string: "https://app.sikemux.com") : URL(string: plane.authConfig?.appOrigin ?? server.origin)
                {
                    openURL(console)
                }
            }
            Hairline(color: palette.border)
            SheetAction(icon: Icons.copy, title: "Copy device key") {
                guard let key = try? plane.identity.deviceIdentity().id() else { return }
                UIPasteboard.general.string = key
                close()
                Toasts.shared.show(String(localized: "Device key copied"))
            }
            if server.isSignedIn {
                Hairline(color: palette.border)
                SheetAction(
                    icon: Icons.logOut, title: String(localized: "Sign out of \(server.displayName)"), danger: true,
                    action: onSignOut)
            }
            if !server.isCloud, [.signedOut, .authExpired, .unreachable].contains(reach) {
                Hairline(color: palette.border)
                SheetAction(
                    icon: Icons.trash, title: String(localized: "Remove \(server.displayName)"), danger: true,
                    action: onRemove)
            }
        }
    }
}

private struct SheetAction: View {
    @Environment(\.palette) private var palette
    let icon: IconDef
    let title: String
    var danger = false
    let action: () -> Void

    var body: some View {
        Button {
            Haptics.select()
            action()
        } label: {
            HStack(spacing: 14) {
                IconView(icon: icon, size: 19).foregroundStyle(danger ? palette.danger : palette.secondary)
                Text(phrase: title).font(Theme.ui(16)).foregroundStyle(
                    danger ? palette.danger : palette.ink)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 6)
            .frame(minHeight: 52)
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
    }
}

private struct SignOutOfServer: View {
    @Environment(\.palette) private var palette
    let server: ServerSummary
    let close: () -> Void
    @State private var busy = false
    /// Why the server could not take this phone off, when it could not.
    @State private var unconfirmed: String?

    var body: some View {
        LogoHeading(
            title: String(localized: "Sign out of \(server.displayName)?"),
            detail: ServerRegistry.shared.othersStay(besides: server.id)
                ?? String(localized: "You'll need to sign in again to see its hosts.")
        ) { ServerLogo(server: server, size: 48) }
        VStack(spacing: 8) {
            if let unconfirmed {
                ProblemLine(text: unconfirmed)
                Text("This phone stays on your account there until the server hears of it.")
                    .font(Theme.meta)
                    .foregroundStyle(palette.tertiary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            ActionButton(
                unconfirmed == nil ? "Sign out" : "Sign out anyway", kind: .danger, busy: busy,
                action: { leave(anyway: unconfirmed != nil) })
            WordButton(title: "Cancel", action: close).disabled(busy)
        }
        .environment(\.roomyControls, true)
    }

    private func leave(anyway: Bool) {
        busy = true
        Task {
            defer { busy = false }
            do {
                let registry = ServerRegistry.shared
                switch (server.isCloud, anyway) {
                case (true, false): try await Leave.signOut()
                case (true, true): await Leave.signOutHere(confirmed: false)
                case (false, false): try await registry.signOut(serverId: server.id)
                case (false, true): await registry.signOutHere(serverId: server.id)
                }
                close()
                Toasts.shared.show(String(localized: "Signed out of \(server.displayName)"))
                if !registry.hasSignedInServer { Router.shared.root() }
            } catch {
                Haptics.warning()
                let unreachable = !server.isCloud && (error as? ApiProblem)?.unreachable == true
                unconfirmed = unreachable ? String(localized: "Can't reach \(server.displayName)") : problem(error)
            }
        }
    }
}

private struct RemoveServer: View {
    let server: ServerSummary
    let close: () -> Void
    @State private var busy = false

    var body: some View {
        LogoHeading(
            title: String(localized: "Remove \(server.displayName)?"),
            detail: String(localized: "Its orgs and hosts leave this phone. Nothing on the server changes.")
        ) { ServerLogo(server: server, size: 48) }
        VStack(spacing: 8) {
            ActionButton("Remove", kind: .danger, busy: busy) {
                busy = true
                Task {
                    await ServerRegistry.shared.removeServer(server.id)
                    close()
                    Toasts.shared.show(String(localized: "\(server.displayName) removed"))
                    if !ServerRegistry.shared.hasSignedInServer { Router.shared.root() }
                }
            }
            WordButton(title: "Cancel", action: close).disabled(busy)
        }
        .environment(\.roomyControls, true)
    }
}
