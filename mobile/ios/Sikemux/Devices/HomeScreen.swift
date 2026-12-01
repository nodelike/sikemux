import SwiftUI

/// The phone's root screen: clean onboarding when 0 hosts are paired, direct single-host Home when 1 host is paired,
/// and Unified Cross-Device Home with 1-tap Host Switcher Pills when 2+ hosts are paired.
struct HomeScreen: View {
    @Environment(\.palette) private var palette
    private let hub = Hub.shared
    private let accountHosts = AccountHosts.shared
    @State private var selectedCore: String?
    @State private var visitedCores: [String] = []
    @State private var hostsShown = false
    @State private var manageHost: PairedDevice?
    @State private var accountShown = false
    @State private var newChatPickShown = false

    private func selectCore(_ core: String?) {
        selectedCore = core
        if let core, !visitedCores.contains(core) {
            visitedCores.append(core)
        }
    }

    var body: some View {
        if let problem = hub.problem {
            PromptScreen(icon: Icons.warning, title: "Couldn't read your paired hosts", detail: problem) {
                ActionButton("Try again", kind: .primary) { Task { await hub.readDevicesAgain() } }
            }
        } else if hub.devices.isEmpty {
            EmptyHome(unpaired: accountHosts.hosts, loaded: accountHosts.loaded, problem: accountHosts.problem)
        } else {
            let devices = hub.devices
            let unpaired = accountHosts.hosts.filter { host in !devices.contains { $0.core == host.key } }
            let singleHost = devices.count == 1 && unpaired.isEmpty
            let activeCore: String? =
                singleHost
                ? devices[0].core
                : selectedCore.flatMap { core in
                    (devices.contains { $0.core == core } || unpaired.contains { $0.key == core }) ? core : nil
                }
            let selectedUnpaired = activeCore.flatMap { core in unpaired.first { $0.key == core } }
            let fullAccess = devices.filter { $0.access == .full }
            let validCores = Set(devices.map(\.core))
            let keptCores: [String] = {
                var list = visitedCores.filter { validCores.contains($0) }
                if let activeCore, validCores.contains(activeCore), !list.contains(activeCore) {
                    list.append(activeCore)
                }
                return list
            }()

            Group {
                if singleHost, let onlyCore = activeCore {
                    HostScoped(core: onlyCore) {
                        ScopedHostHome(
                            core: onlyCore, devices: devices, accountHosts: accountHosts.hosts,
                            unpaired: unpaired, selectedCore: onlyCore,
                            onSelect: selectCore,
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
                    ZStack {
                        let isAll = activeCore == nil
                        allHostsView(devices: devices, unpaired: unpaired, fullAccess: fullAccess)
                            .opacity(isAll ? 1 : 0)
                            .allowsHitTesting(isAll)
                            .accessibilityHidden(!isAll)
                            .zIndex(isAll ? 1 : 0)

                        ForEach(keptCores, id: \.self) { core in
                            let isThis = activeCore == core
                            HostScoped(core: core) {
                                ScopedHostHome(
                                    core: core, devices: devices, accountHosts: accountHosts.hosts,
                                    unpaired: unpaired, selectedCore: activeCore,
                                    onSelect: selectCore,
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
                            .opacity(isThis ? 1 : 0)
                            .allowsHitTesting(isThis)
                            .accessibilityHidden(!isThis)
                            .zIndex(isThis ? 1 : 0)
                        }

                        if let selectedUnpaired {
                            UnpairedHostHome(
                                host: selectedUnpaired, devices: devices, accountHosts: accountHosts.hosts,
                                unpaired: unpaired, selectedCore: activeCore,
                                onSelect: selectCore,
                                onOpenHosts: {
                                    manageHost = nil
                                    hostsShown = true
                                },
                                onManageHost: { device in
                                    manageHost = device
                                    hostsShown = true
                                },
                                onOpenAccount: { accountShown = true }
                            )
                            .zIndex(2)
                        }
                    }
                }
            }
            .watchingHosts(devices.map(\.core))
            .sheet(shown: $hostsShown) {
                HostsSheet(
                    devices: devices, selectedCore: activeCore, initialHost: manageHost,
                    onSelect: selectCore,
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
                devices: devices, accountHosts: accountHosts.hosts, unpaired: unpaired, selectedCore: nil,
                onSelect: selectCore,
                onOpenHosts: {
                    manageHost = nil
                    hostsShown = true
                },
                onManageHost: { device in
                    manageHost = device
                    hostsShown = true
                })

            UnifiedHome(
                devices: devices, accountHosts: accountHosts.hosts, unpaired: unpaired)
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
    let unpaired: [WireDevice]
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
        let connecting = !showOnline && status.connecting && status.problem == nil
        let view = live.view
        let scope = view?.project(id: device?.project)
        let hostName =
            onAccount.map(\.name).flatMap { $0.isEmpty ? nil : $0 } ?? device?.displayName ?? String(localized: "Host")
        let many = devices.count + unpaired.count > 1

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
                        OnlineDot(online: showOnline, connecting: connecting)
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
                    devices: devices, accountHosts: accountHosts, unpaired: unpaired, selectedCore: selectedCore,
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

private struct UnpairedHostHome: View {
    @Environment(\.palette) private var palette
    let host: WireDevice
    let devices: [PairedDevice]
    let accountHosts: [WireDevice]
    let unpaired: [WireDevice]
    let selectedCore: String?
    let onSelect: (String?) -> Void
    let onOpenHosts: () -> Void
    let onManageHost: (PairedDevice) -> Void
    let onOpenAccount: () -> Void
    @State private var asking = false

    var body: some View {
        let state = HostJoins.shared.states[host.key]
        let isJoining: Bool =
            if case .joining = state { true } else { false }
        let since: Date? =
            if case .joining(let date) = state { date } else { nil }
        let failure: JoinFailure? =
            if case .stopped(let error) = state { error } else { nil }

        Screen {
            HStack(spacing: 6) {
                Text("Home")
                    .font(Theme.ui(26, .semibold))
                    .tracking(-0.7)
                    .foregroundStyle(palette.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityAddTraits(.isHeader)
                Button(action: onOpenAccount) {
                    Avatar(size: 28).frame(width: 42, height: 44)
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Account")
            }
            .padding(.leading, 16)
            .padding(.trailing, 8)
            .frame(height: 54)

            HostSwitcher(
                devices: devices, accountHosts: accountHosts, unpaired: unpaired, selectedCore: selectedCore,
                onSelect: onSelect, onOpenHosts: onOpenHosts, onManageHost: onManageHost)

            if isJoining {
                HStack(spacing: 10) {
                    Working()
                    Text(
                        asking
                            ? String(localized: "Waiting for \(host.name) to allow this phone")
                            : String(localized: "Reaching \(host.name)…")
                    )
                    .metaStyle(palette)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .padding(.bottom, 120)
            } else {
                Prompt(
                    icon: Icons.laptop,
                    title: failure?.title ?? String(localized: "Can't reach \(host.name)"),
                    detail: failure?.detail
                        ?? String(localized: "It may be asleep, offline, or have remote access turned off."),
                    fill: true
                ) {
                    ActionButton("Try again") {
                        Haptics.tap()
                        HostJoins.shared.retry(host)
                    }
                    .padding(.top, 24)
                }
            }
        }
        .task(id: since) {
            asking = false
            guard let since else { return }
            try? await Task.sleep(for: .seconds(max(0, HostJoins.askingAfter + since.timeIntervalSinceNow)))
            if !Task.isCancelled { asking = true }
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
