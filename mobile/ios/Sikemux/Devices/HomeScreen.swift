import SwiftUI

/// The phone's root screen: clean onboarding when 0 hosts are paired, direct single-host Home when 1 host is paired,
/// and Unified Cross-Device Home with 1-tap Host Switcher Pills when 2+ hosts are paired.
struct HomeScreen: View {
    @Environment(\.palette) private var palette
    private let hub = Hub.shared
    private let accountHosts = AccountHosts.shared
    @State private var selectedCore: String?
    @State private var hostsShown = false
    @State private var manageHost: PairedDevice?
    @State private var accountShown = false
    @State private var newChatPickShown = false

    var body: some View {
        if let problem = hub.problem {
            PromptScreen(icon: Icons.warning, title: "Couldn't read your paired hosts", detail: problem) {
                ActionButton("Try again", kind: .primary) { Task { await hub.readDevicesAgain() } }
            }
        } else if hub.devices.isEmpty {
            EmptyHome(unpaired: accountHosts.hosts, loaded: accountHosts.loaded, problem: accountHosts.problem)
        } else {
            let devices = hub.devices
            let activeCore: String? =
                devices.count == 1
                ? devices[0].core
                : selectedCore.flatMap { core in devices.contains { $0.core == core } ? core : nil }
            let fullAccess = devices.filter { $0.access == .full }
            let unpaired = accountHosts.hosts.filter { host in !devices.contains { $0.core == host.key } }

            Group {
                if let activeCore {
                    HostScoped(core: activeCore) {
                        ScopedHostHome(
                            core: activeCore, devices: devices, accountHosts: accountHosts.hosts,
                            selectedCore: activeCore,
                            onSelect: { selectedCore = $0 },
                            onOpenHosts: {
                                manageHost = nil
                                hostsShown = true
                            },
                            onManageHost: { device in
                                manageHost = device
                                hostsShown = true
                            },
                            onOpenAccount: { accountShown = true })
                    }
                } else {
                    allHostsView(devices: devices, unpaired: unpaired, fullAccess: fullAccess)
                }
            }
            .watchingHosts(devices.map(\.core))
            .sheet(shown: $hostsShown) {
                HostsSheet(
                    devices: devices, selectedCore: activeCore, initialHost: manageHost,
                    onSelect: { selectedCore = $0 },
                    onClose: {
                        hostsShown = false
                        manageHost = nil
                    })
            }
            .sheet(shown: $newChatPickShown) {
                NewChatHostSheet(
                    devices: fullAccess, accountHosts: accountHosts.hosts,
                    onPick: { Router.shared.push(.newChat(core: $0)) },
                    onClose: { newChatPickShown = false })
            }
            .accountSheet(shown: $accountShown)
        }
    }

    private func allHostsView(
        devices: [PairedDevice], unpaired: [WireDevice], fullAccess: [PairedDevice]
    ) -> some View {
        Screen {
            HStack(spacing: 6) {
                Text("Home")
                    .font(Theme.ui(26, .semibold))
                    .tracking(-0.7)
                    .foregroundStyle(palette.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityAddTraits(.isHeader)
                if !fullAccess.isEmpty {
                    Button {
                        startNewChatInAll(fullAccess)
                    } label: {
                        IconView(icon: Icons.plus, size: 20)
                            .foregroundStyle(palette.ink)
                            .frame(width: 42, height: 44)
                            .contentShape(Circle())
                    }
                    .buttonStyle(PressFade())
                    .accessibilityLabel("New chat")
                }
                Button {
                    accountShown = true
                } label: {
                    Avatar(size: 28).frame(width: 42, height: 44)
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Account")
            }
            .padding(.leading, 16)
            .padding(.trailing, 8)
            .frame(height: 54)

            HostSwitcher(
                devices: devices, accountHosts: accountHosts.hosts, selectedCore: nil,
                onSelect: { selectedCore = $0 },
                onOpenHosts: {
                    manageHost = nil
                    hostsShown = true
                },
                onManageHost: { device in
                    manageHost = device
                    hostsShown = true
                })

            UnifiedHome(
                devices: devices, accountHosts: accountHosts.hosts, unpaired: unpaired,
                onSelectHost: { selectedCore = $0 })
        }
    }

    private func startNewChatInAll(_ fullAccess: [PairedDevice]) {
        Haptics.tap()
        let onlineFull = fullAccess.filter { Hub.shared.live($0.core).isOpen }
        if onlineFull.count == 1 {
            Router.shared.push(.newChat(core: onlineFull[0].core))
            return
        }
        if fullAccess.count == 1 {
            Router.shared.push(.newChat(core: fullAccess[0].core))
            return
        }
        newChatPickShown = true
    }
}

private struct ScopedHostHome: View {
    @Environment(\.palette) private var palette
    let core: String
    let devices: [PairedDevice]
    let accountHosts: [WireDevice]
    let selectedCore: String?
    let onSelect: (String?) -> Void
    let onOpenHosts: () -> Void
    let onManageHost: (PairedDevice) -> Void
    let onOpenAccount: () -> Void

    @State private var searching = false
    @State private var picking = false
    @State private var tab: Route.DeviceTab = .agents
    @State private var scrolled: CGFloat = 0
    @State private var headHeight: CGFloat = 0

    var body: some View {
        let live = Hub.shared.live(core)
        let device = devices.first { $0.core == core }
        let onAccount = accountHosts.first { $0.key == core }
        let status = HostStatus(live, device: device)
        let showOnline = status.online || (status.stale && live.quietReconnect)
        let view = live.view
        let scope = view?.project(id: device?.project)
        let hostName =
            onAccount.map(\.name).flatMap { $0.isEmpty ? nil : $0 } ?? device?.displayName ?? String(localized: "Host")
        let many = devices.count > 1

        Screen {
            HStack(spacing: 6) {
                if many {
                    Text("Home")
                        .font(Theme.ui(26, .semibold))
                        .tracking(-0.7)
                        .foregroundStyle(palette.ink)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityAddTraits(.isHeader)
                } else {
                    HStack(spacing: 8) {
                        Text(hostName)
                            .font(Theme.ui(24, .semibold))
                            .tracking(-0.6)
                            .foregroundStyle(palette.ink)
                            .lineLimit(1)
                            .accessibilityAddTraits(.isHeader)
                        OnlineDot(online: showOnline)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }

                HStack(spacing: 0) {
                    if view != nil && status.online && !searching && tab != .artifacts {
                        IconButton(icon: Icons.search, label: "Search chats") {
                            Haptics.tap()
                            searching = true
                        }
                    }
                    if view != nil && device?.access == .full && status.online {
                        Button {
                            Haptics.tap()
                            Router.shared.push(.newChat(core: core, project: scope?.id))
                        } label: {
                            IconView(icon: Icons.plus, size: 20)
                                .foregroundStyle(palette.ink)
                                .frame(width: 42, height: 44)
                                .contentShape(Circle())
                        }
                        .buttonStyle(PressFade())
                        .accessibilityLabel("New chat")
                    }
                    if !many {
                        IconButton(icon: Icons.more, label: "Manage hosts") {
                            Haptics.tap()
                            onOpenHosts()
                        }
                    }
                    Button(action: onOpenAccount) {
                        Avatar(size: 28).frame(width: 42, height: 44)
                    }
                    .buttonStyle(PressFade())
                    .accessibilityLabel("Account")
                }
            }
            .padding(.leading, 16)
            .padding(.trailing, 8)
            .frame(height: 54)

            if many {
                HostSwitcher(
                    devices: devices, accountHosts: accountHosts, selectedCore: selectedCore,
                    onSelect: onSelect, onOpenHosts: onOpenHosts, onManageHost: onManageHost)
            }

            DeviceBody(
                core: core, searching: $searching, picking: $picking, tab: $tab, scrolled: $scrolled,
                headHeight: $headHeight
            )
            .id(core)
        }
        .onChange(of: core) {
            searching = false
            picking = false
            scrolled = 0
        }
    }
}

/// Clean onboarding shown directly at root when 0 hosts are paired.
private struct EmptyHome: View {
    @Environment(\.palette) private var palette
    let unpaired: [WireDevice]
    let loaded: Bool
    let problem: String?
    @State private var accountShown = false
    @State private var addingAt: Int?

    var body: some View {
        let adding = addingAt == unpaired.count
        let empty = unpaired.isEmpty && loaded

        Screen {
            HStack(spacing: 8) {
                Text("Home")
                    .font(Theme.ui(26, .semibold))
                    .tracking(-0.7)
                    .foregroundStyle(palette.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityAddTraits(.isHeader)
                if !unpaired.isEmpty {
                    IconButton(icon: Icons.plus, label: "Pair a host") {
                        Haptics.tap()
                        addingAt = unpaired.count
                    }
                }
                Button {
                    accountShown = true
                } label: {
                    Avatar(size: 28).frame(width: 44, height: 44)
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Account")
            }
            .padding(.leading, 16)
            .padding(.trailing, 8)
            .frame(height: 56)
            .padding(.bottom, 6)

            ScrollViewReader { scroller in
                ScrollView(showsIndicators: false) {
                    VStack(spacing: 10) {
                        ForEach(unpaired, id: \.key) { AccountHostCard(host: $0) }
                        if unpaired.isEmpty && !loaded { AccountNote(problem: problem) }
                        if empty || adding {
                            HostSlot(onDismiss: adding && !unpaired.isEmpty ? { addingAt = nil } : nil)
                            BringItIn().id("bring")
                        }
                        if !unpaired.isEmpty, let problem { AccountNote(problem: problem) }
                    }
                    .padding(.horizontal, 16)
                    .padding(.bottom, bottomGap + 12)
                }
                .refreshable {
                    AccountHosts.shared.retry()
                    await Hub.shared.reloadDevices()
                }
                .onChange(of: adding) { _, now in
                    if now { withAnimation { scroller.scrollTo("bring", anchor: .bottom) } }
                }
            }
        }
        .accountSheet(shown: $accountShown)
    }
}
