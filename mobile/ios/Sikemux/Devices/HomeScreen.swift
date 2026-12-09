import SwiftUI

/// The phone's root screen: clean onboarding when 0 hosts are paired, direct single-host Home when 1 host is paired,
/// and Unified Cross-Device Home with 1-tap Host Switcher Pills when 2+ hosts are paired.
struct HomeScreen: View {
    @Environment(\.palette) private var palette
    private let hub = Hub.shared
    private let accountHosts = AccountHosts.shared
    @State private var selectedCore: String?
    @State private var visitedCores: [String] = []
    @State private var section: HomeSection = .agents
    @State private var drawerOpen = false
    @State private var unifiedProjectKey: String?
    @State private var searchingCore: String?
    @State private var hostsShown = false
    @State private var limitsShown = false
    @State private var manageHost: PairedDevice?
    @State private var accountShown = false
    @State private var snoozeTick = 0

    private func selectCore(_ core: String?) {
        searchingCore = nil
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
            let activePairedCore = selectedUnpaired == nil ? activeCore : nil
            let fullAccess = devices.filter { $0.access == .full }
            let validCores = Set(devices.map(\.core))
            let keptCores: [String] = {
                var list = visitedCores.filter { validCores.contains($0) }
                if let activeCore, validCores.contains(activeCore), !list.contains(activeCore) {
                    list.append(activeCore)
                }
                return list
            }()

            let activePalette: Palette =
                if let core = activePairedCore {
                    HostLook.palette(hub.live(core), hub.device(core))
                } else {
                    .standard
                }
            let sidebarProjects = HomeSidebarBuilder.projects(devices: devices, activeCore: activePairedCore)
            let selectedProjectKey: String? =
                if let core = activePairedCore, let projectId = hub.device(core)?.project,
                    sidebarProjects.contains(where: { $0.key == projectId })
                {
                    projectId
                } else if activePairedCore == nil, let key = unifiedProjectKey,
                    sidebarProjects.contains(where: { $0.key == key })
                {
                    key
                } else {
                    nil
                }
            let selectedProject = selectedProjectKey.flatMap { key in
                sidebarProjects.first { $0.key == key }
            }
            let _ = snoozeTick
            let now = Date()
            let nextSnoozeExpiryMs = HomeSidebarBuilder.nextSnoozeExpiryMs(
                devices: devices, activeCore: activePairedCore, now: now)
            let allAgentsCount = HomeSidebarBuilder.activeAgentsCount(
                devices: devices, activeCore: activePairedCore, selectedProject: nil)
            let allAsksCount = HomeSidebarBuilder.pendingAsksCount(
                devices: devices, activeCore: activePairedCore, selectedProject: nil, now: now)
            let pendingAsks = HomeSidebarBuilder.pendingAsksCount(
                devices: devices, activeCore: activePairedCore, selectedProject: selectedProject, now: now)
            let allArtifactsCount = HomeSidebarBuilder.artifactsCount(devices: devices, activeCore: activePairedCore)
            let sidebarHosts = HomeSidebarBuilder.hosts(
                devices: devices, accountHosts: accountHosts.hosts, unpaired: unpaired, selectedCore: activeCore)
            let searchAgents = HomeSidebarBuilder.searchAgents(devices: devices, activeCore: activePairedCore)
            let searchRecents = HomeSidebarBuilder.searchRecents(
                devices: devices, accountHosts: accountHosts.hosts, activeCore: activePairedCore)
            let sidebarData = HomeSidebarData(
                allAgentsCount: allAgentsCount,
                allAsksCount: allAsksCount,
                allArtifactsCount: allArtifactsCount,
                totalAsksCount: allAsksCount,
                projects: sidebarProjects,
                selectedProjectKey: selectedProjectKey,
                hosts: sidebarHosts,
                singleHost: singleHost,
                searchAgents: searchAgents,
                searchRecents: searchRecents
            )
            let isSearching = searchingCore != nil && searchingCore == activeCore
            let onNewChat = resolveNewChat(
                activePairedCore: activePairedCore,
                selectedUnpaired: selectedUnpaired,
                fullAccess: fullAccess,
                selectedProject: selectedProject
            )
            let showCorner =
                !isSearching && selectedUnpaired == nil && section != .asks && (pendingAsks > 0 || onNewChat != nil)

            HomeSidebarOverlay(
                open: $drawerOpen,
                section: section,
                data: sidebarData,
                gestureEnabled: !isSearching && !hostsShown && !limitsShown && !accountShown && section != .asks,
                onSelectSection: { section = $0 },
                onSelectProject: { key in
                    if let core = activePairedCore {
                        if let key { ShareExtension.noteOpenProject(core: core, project: key) }
                        hub.updateOptimistic(core) { $0.project = key }
                    } else {
                        unifiedProjectKey = key
                    }
                },
                onSelectHost: selectCore,
                onNewChat: onNewChat,
                onOpenHosts: {
                    manageHost = nil
                    hostsShown = true
                },
                onOpenSettings: { accountShown = true }
            ) {
                ZStack {
                    if singleHost, let onlyCore = activeCore {
                        HostScoped(core: onlyCore) {
                            ScopedHostHome(
                                core: onlyCore, devices: devices, accountHosts: accountHosts.hosts,
                                unpaired: unpaired, selectedCore: onlyCore, section: section,
                                selectedProject: selectedProject,
                                searching: Binding(
                                    get: { searchingCore == onlyCore },
                                    set: { searchingCore = $0 ? onlyCore : nil }
                                ),
                                onOpenSidebar: { drawerOpen = true },
                                onClearProject: {
                                    hub.updateOptimistic(onlyCore) { $0.project = nil }
                                },
                                onSelect: selectCore,
                                onOpenHosts: {
                                    manageHost = nil
                                    hostsShown = true
                                },
                                onManageHost: { device in
                                    manageHost = device
                                    hostsShown = true
                                },
                                onOpenLimits: { limitsShown = true },
                                onExitAsks: { section = .agents }
                            )
                        }
                    } else {
                        ZStack {
                            let isAll = activeCore == nil
                            allHostsView(
                                devices: devices, unpaired: unpaired,
                                selectedProject: activeCore == nil ? selectedProject : nil
                            )
                            .opacity(isAll ? 1 : 0)
                            .allowsHitTesting(isAll)
                            .accessibilityHidden(!isAll)
                            .zIndex(isAll ? 1 : 0)

                            ForEach(keptCores, id: \.self) { core in
                                let isThis = activeCore == core
                                HostScoped(core: core) {
                                    ScopedHostHome(
                                        core: core, devices: devices, accountHosts: accountHosts.hosts,
                                        unpaired: unpaired, selectedCore: activeCore, section: section,
                                        selectedProject: isThis ? selectedProject : nil,
                                        searching: Binding(
                                            get: { searchingCore == core },
                                            set: { searchingCore = $0 ? core : nil }
                                        ),
                                        onOpenSidebar: { drawerOpen = true },
                                        onClearProject: {
                                            hub.updateOptimistic(core) { $0.project = nil }
                                        },
                                        onSelect: selectCore,
                                        onOpenHosts: {
                                            manageHost = nil
                                            hostsShown = true
                                        },
                                        onManageHost: { device in
                                            manageHost = device
                                            hostsShown = true
                                        },
                                        onOpenLimits: { limitsShown = true },
                                        onExitAsks: { section = .agents }
                                    )
                                }
                                .opacity(isThis ? 1 : 0)
                                .allowsHitTesting(isThis)
                                .accessibilityHidden(!isThis)
                                .zIndex(isThis ? 1 : 0)
                            }

                            if let selectedUnpaired {
                                UnpairedHostHome(
                                    host: selectedUnpaired, devices: devices, accountHosts: accountHosts.hosts,
                                    unpaired: unpaired, selectedCore: activeCore, section: section,
                                    onOpenSidebar: { drawerOpen = true },
                                    onSelect: selectCore,
                                    onOpenHosts: {
                                        manageHost = nil
                                        hostsShown = true
                                    },
                                    onManageHost: { device in
                                        manageHost = device
                                        hostsShown = true
                                    },
                                    onOpenLimits: { limitsShown = true }
                                )
                                .zIndex(2)
                            }
                        }
                    }

                    if showCorner {
                        HomeCornerOverlay(
                            pendingAsks: pendingAsks,
                            onAsksTab: section == .asks,
                            onToggleAsks: {
                                section = section == .asks ? .agents : .asks
                            },
                            onNewChat: onNewChat
                        )
                        .zIndex(5)
                    }
                }
            }
            .environment(\.palette, activePalette)
            .watchingHosts(devices.map(\.core))
            .task(id: nextSnoozeExpiryMs) {
                guard let expiry = nextSnoozeExpiryMs else { return }
                let nowMs = Int(Date().timeIntervalSince1970 * 1000)
                let waitMs = max(0, expiry - nowMs) + 1
                try? await Task.sleep(for: .milliseconds(waitMs))
                if !Task.isCancelled { snoozeTick += 1 }
            }
            .sheet(shown: $hostsShown) {
                HostsSheet(
                    devices: devices, selectedCore: activeCore, initialHost: manageHost,
                    onSelect: selectCore,
                    onClose: {
                        hostsShown = false
                        manageHost = nil
                    })
            }
            .sheet(shown: $limitsShown, tall: false, scrolls: false) {
                LimitsSheet(
                    devices: devices, initialCoreFilter: activeCore,
                    onClose: { limitsShown = false })
            }
            .accountSheet(shown: $accountShown)
        }
    }

    private func allHostsView(
        devices: [PairedDevice], unpaired: [WireDevice], selectedProject: SidebarProject?
    ) -> some View {
        Screen {
            if section != .asks {
                HomeTopBar(
                    title: section.title,
                    offlineDot: nil,
                    showSearch: false,
                    limitsCoreFilter: nil,
                    onOpenSidebar: { drawerOpen = true },
                    onSearch: {},
                    onOpenLimits: { limitsShown = true }
                )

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

                if let selectedProject {
                    ActiveProjectScopeBar(
                        project: selectedProject,
                        onOpenSidebar: { drawerOpen = true },
                        onClear: { unifiedProjectKey = nil }
                    )
                }
            }

            UnifiedHome(
                devices: devices,
                accountHosts: accountHosts.hosts,
                unpaired: unpaired,
                section: section,
                selectedProject: selectedProject,
                onExitAsks: { section = .agents }
            )
        }
    }

    private func resolveNewChat(
        activePairedCore: String?,
        selectedUnpaired: WireDevice?,
        fullAccess: [PairedDevice],
        selectedProject: SidebarProject?
    ) -> (() -> Void)? {
        guard selectedUnpaired == nil else { return nil }
        if let core = activePairedCore {
            let live = hub.live(core)
            let device = hub.device(core)
            let status = HostStatus(live, device: device)
            guard device?.access == .full, !status.unpaired, live.view != nil else { return nil }
            let projectId = device?.project
            return { Router.shared.push(.newChat(core: core, project: projectId)) }
        }
        guard !fullAccess.isEmpty else { return nil }
        return {
            if let target = LastNewChatHost.resolve(selectedCore: nil, devices: fullAccess) {
                let projectId = selectedProject?.projectIdsByCore[target]?.first
                Router.shared.push(.newChat(core: target, project: projectId))
            }
        }
    }
}

private struct HomeTopBar: View {
    @Environment(\.palette) private var palette
    let title: String
    let offlineDot: (online: Bool, connecting: Bool)?
    let showSearch: Bool
    let limitsCoreFilter: String?
    let onOpenSidebar: () -> Void
    let onSearch: () -> Void
    let onOpenLimits: () -> Void

    var body: some View {
        HStack(spacing: 4) {
            Button {
                Haptics.tap()
                onOpenSidebar()
            } label: {
                IconView(icon: Icons.menu, size: 21)
                    .foregroundStyle(palette.secondary)
                    .frame(width: 40, height: 40)
                    .contentShape(Circle())
            }
            .buttonStyle(PressFade())
            .accessibilityLabel("Open sidebar")

            HStack(spacing: 8) {
                Text(title)
                    .font(Theme.ui(24, .semibold))
                    .tracking(-0.7)
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .accessibilityAddTraits(.isHeader)
                if let offlineDot, !offlineDot.online {
                    OnlineDot(online: false, connecting: offlineDot.connecting)
                }
            }
            .padding(.leading, 2)
            .frame(maxWidth: .infinity, alignment: .leading)

            HStack(spacing: 0) {
                if showSearch {
                    IconButton(icon: Icons.search, label: "Search chats") {
                        Haptics.tap()
                        onSearch()
                    }
                }
                LimitsHeaderButton(coreFilter: limitsCoreFilter, action: onOpenLimits)
            }
        }
        .padding(.leading, 6)
        .padding(.trailing, 8)
        .frame(height: 48)
    }
}

private struct ScopedHostHome: View {
    @Environment(\.palette) private var palette
    let core: String
    let devices: [PairedDevice]
    let accountHosts: [WireDevice]
    let unpaired: [WireDevice]
    let selectedCore: String?
    let section: HomeSection
    let selectedProject: SidebarProject?
    @Binding var searching: Bool
    let onOpenSidebar: () -> Void
    let onClearProject: () -> Void
    let onSelect: (String?) -> Void
    let onOpenHosts: () -> Void
    let onManageHost: (PairedDevice) -> Void
    let onOpenLimits: () -> Void
    let onExitAsks: () -> Void

    var body: some View {
        let live = Hub.shared.live(core)
        let device = devices.first { $0.core == core }
        let status = HostStatus(live, device: device)
        let showOnline = status.online || (status.stale && live.quietReconnect)
        let connecting = !showOnline && status.connecting && status.problem == nil
        let view = live.view
        let many = devices.count + unpaired.count > 1

        Screen {
            if section != .asks || searching {
                HomeTopBar(
                    title: section.title,
                    offlineDot: many ? nil : (online: showOnline, connecting: connecting),
                    showSearch: view != nil && status.online && !searching && section != .artifacts,
                    limitsCoreFilter: core,
                    onOpenSidebar: onOpenSidebar,
                    onSearch: { searching = true },
                    onOpenLimits: onOpenLimits
                )

                if many {
                    HostSwitcher(
                        devices: devices, accountHosts: accountHosts, unpaired: unpaired, selectedCore: selectedCore,
                        onSelect: onSelect, onOpenHosts: onOpenHosts, onManageHost: onManageHost)
                }

                if let selectedProject, !searching {
                    ActiveProjectScopeBar(
                        project: selectedProject,
                        onOpenSidebar: onOpenSidebar,
                        onClear: onClearProject
                    )
                }
            }

            DeviceBody(core: core, searching: $searching, section: section, onExitAsks: onExitAsks)
                .id(core)
        }
        .onChange(of: core) {
            searching = false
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
    let section: HomeSection
    let onOpenSidebar: () -> Void
    let onSelect: (String?) -> Void
    let onOpenHosts: () -> Void
    let onManageHost: (PairedDevice) -> Void
    let onOpenLimits: () -> Void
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
            HomeTopBar(
                title: section.title,
                offlineDot: nil,
                showSearch: false,
                limitsCoreFilter: nil,
                onOpenSidebar: onOpenSidebar,
                onSearch: {},
                onOpenLimits: onOpenLimits
            )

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
                IconButton(icon: Icons.settings, label: "Settings") {
                    Haptics.tap()
                    accountShown = true
                }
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
