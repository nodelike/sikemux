import SwiftUI

/// Every server this phone is signed in to, how each is doing, and a way to add another.
struct ServersScreen: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    @State private var opened: ServerId?
    @State private var openedShown = false
    @State private var adding = false
    @State private var fresh: ServerId?
    private let registry = ServerRegistry.shared

    var body: some View {
        let servers = registry.listed
        Screen {
            Nav("Servers", back: "Back")
            ScrollView {
                VStack(spacing: 10) {
                    InsetCard {
                        ForEach(servers) { server in
                            if server.id != servers.first?.id { InsetDivider(inset: 67) }
                            ServerRow(server: server) { open(server.id) }
                                .background(fresh == server.id ? palette.accentSoft : .clear)
                        }
                    }
                    InsetCard {
                        InsetActionRow(
                            icon: Icons.plus, title: "Add server", iconColor: palette.accent, titleColor: palette.accent
                        ) {
                            Haptics.select()
                            adding = true
                        }
                    }
                    Text("Each server keeps its own orgs, hosts and sign-in. They all stay live together.")
                        .font(Theme.meta)
                        .lineSpacing(2)
                        .foregroundStyle(palette.tertiary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 30)
                        .padding(.top, 4)
                }
                .padding(.horizontal, 16)
                .padding(.top, 10)
                .padding(.bottom, bottomGap)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        .sheet(shown: $openedShown) {
            if let opened, let server = registry.summary(opened) {
                ServerSheet(server: server) { openedShown = false }.id(opened)
            }
        }
        .sheet(shown: $adding) {
            AddServerSheet(shown: $adding, onAdded: flash)
        }
    }

    private func open(_ id: ServerId) {
        Haptics.select()
        opened = id
        openedShown = true
    }

    /// Lights the new server's row for a moment, so it is easy to find among the others.
    private func flash(_ id: ServerId) {
        guard !still else { return }
        fresh = id
        Task {
            try? await Task.sleep(for: .seconds(0.4))
            withAnimation(.easeOut(duration: 1.8)) { fresh = nil }
        }
    }
}

private struct ServerRow: View {
    @Environment(\.palette) private var palette
    let server: ServerSummary
    let open: () -> Void
    @State private var busy = false

    var body: some View {
        HStack(spacing: 4) {
            Button(action: open) {
                HStack(spacing: 13) {
                    ServerLogo(server: server, size: 40)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(verbatim: server.displayName)
                            .font(Theme.ui(16, .medium))
                            .tracking(-0.25)
                            .foregroundStyle(server.reach == .connected ? palette.ink : palette.secondary)
                            .lineLimit(1)
                        ServerStatusLine(server: server, retrying: busy)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.vertical, 12)
                .contentShape(Rectangle())
            }
            .buttonStyle(PressFade())
            .accessibilityElement(children: .combine)
            action
            IconButton(icon: Icons.more, label: String(localized: "More about \(server.displayName)"), action: open)
        }
        .padding(.leading, 14)
        .padding(.trailing, 4)
        .frame(minHeight: 68)
    }

    @ViewBuilder
    private var action: some View {
        switch server.reach {
        case .unreachable where !busy: Chip(title: "Retry") { retry() }
        case .authExpired, .signedOut:
            Chip(title: "Sign in", busy: busy) {
                busy = true
                Task {
                    await ServerRegistry.shared.signInAgain(server.id)
                    busy = false
                }
            }
        default: EmptyView()
        }
    }

    private func retry() {
        busy = true
        Task {
            await ServerRegistry.shared.retry(server.id)
            busy = false
        }
    }
}

/// The server's own logo, or Sikemux's mark for Sikemux Cloud.
struct ServerLogo: View {
    let server: ServerSummary
    let size: CGFloat

    var body: some View {
        LogoTile(name: server.displayName, address: server.iconUrl, isSikemux: server.isCloud, size: size)
    }
}

/// How a server is doing: a mark and a few words.
struct ServerStatusLine: View {
    @Environment(\.palette) private var palette
    let server: ServerSummary
    var retrying = false

    var body: some View {
        let reach = retrying ? .connecting : server.reach
        HStack(spacing: 7) {
            ReachMark(reach: reach)
            Text(verbatim: retrying ? String(localized: "Connecting…") : server.statusLine)
                .font(Theme.ui(13))
                .foregroundStyle(palette.secondary)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

struct ReachMark: View {
    @Environment(\.palette) private var palette
    let reach: ServerReach

    var body: some View {
        Group {
            switch reach {
            case .connected: Circle().fill(palette.live).frame(width: 7, height: 7)
            case .connecting: ProgressView().controlSize(.mini).tint(palette.secondary)
            case .authExpired, .pendingApproval: Circle().fill(palette.warn).frame(width: 7, height: 7)
            case .unreachable, .signedOut:
                Circle().strokeBorder(palette.inkFaint, lineWidth: 1.5).frame(width: 8, height: 8)
            }
        }
        .frame(width: 10)
        .accessibilityHidden(true)
    }
}
