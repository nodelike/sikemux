import SwiftUI
import UIKit

enum HomeSection: String, CaseIterable, Hashable {
    case agents
    case asks
    case artifacts

    init(route: Route.DeviceTab) {
        switch route {
        case .agents, .recent: self = .agents
        case .calls: self = .asks
        case .artifacts: self = .artifacts
        }
    }

    var title: String {
        switch self {
        case .agents: String(localized: "Agents")
        case .asks: String(localized: "Asks")
        case .artifacts: String(localized: "Artifacts")
        }
    }

    var icon: IconDef {
        switch self {
        case .agents: Icons.agents
        case .asks: Icons.bell
        case .artifacts: Icons.presentation
        }
    }
}

enum ProjectSidebarStanding: Hashable {
    case needsYou(Int)
    case working
    case done
    case quiet
}

struct SidebarProject: Identifiable, Hashable {
    let key: String
    let name: String
    let org: ProjectOrg?
    let agentCount: Int
    let asksCount: Int
    let artifactsCount: Int
    let crew: [String]
    let standing: ProjectSidebarStanding
    let pathsByCore: [String: Set<String>]
    let projectIdsByCore: [String: Set<String>]
    let primaryProject: ProjectInfo?

    var id: String { key }
}

enum SidebarHostDotState: Int, Hashable {
    case online = 0
    case connecting = 1
    case offline = 2
}

struct SidebarHost: Identifiable, Hashable {
    let core: String
    let name: String
    let hostKind: HostKind
    let dotState: SidebarHostDotState
    let agentCount: Int
    let selected: Bool

    var id: String { core }

    var metaText: String {
        switch dotState {
        case .online:
            if agentCount <= 0 { return String(localized: "Online") }
            return agentCount == 1 ? String(localized: "1 agent") : String(localized: "\(agentCount) agents")
        case .connecting:
            return String(localized: "Connecting…")
        case .offline:
            return String(localized: "Offline")
        }
    }
}

struct HomeSidebarData {
    let allAgentsCount: Int
    let allAsksCount: Int
    let allArtifactsCount: Int
    let totalAsksCount: Int
    let projects: [SidebarProject]
    let selectedProjectKey: String?
    let hosts: [SidebarHost]
    let singleHost: Bool
    let searchAgents: [SidebarSearchAgent]
    let searchRecents: [SidebarSearchRecent]
}

@MainActor
enum HomeSidebarBuilder {
    static func projects(devices: [PairedDevice], activeCore: String?) -> [SidebarProject] {
        if let activeCore {
            guard let view = Hub.shared.live(activeCore).view else { return [] }
            let calls = HostCalls.of(activeCore)
            let artifacts = HostArtifacts.of(activeCore).items
            return view.workspace.shownProjects.map { project in
                let openAgents = view.inbox.agents.filter {
                    $0.chief != true && $0.snoozedUntil == nil && $0.settledAt == nil && $0.project == project.id
                }
                let count = max(openAgents.count, max(0, project.agents ?? 0))
                let asksCount =
                    view.calls != nil ? calls.open(in: project).count : (project.calls ?? 0)
                let artifactsCount = artifacts.filter { item in
                    guard let itemProject = item.project else { return false }
                    return itemProject == project.path || itemProject == project.id
                }.count
                let crew = distinctCrew(from: openAgents)
                let standing = resolveStanding(
                    projectStanding: project.standing,
                    asksCount: asksCount,
                    agents: openAgents
                )
                return SidebarProject(
                    key: project.id,
                    name: project.name,
                    org: view.workspace.org(of: project),
                    agentCount: count,
                    asksCount: asksCount,
                    artifactsCount: artifactsCount,
                    crew: crew,
                    standing: standing,
                    pathsByCore: [activeCore: [project.path]],
                    projectIdsByCore: [activeCore: [project.id]],
                    primaryProject: project
                )
            }
        }
        return unifiedProjects(devices: devices)
    }

    static func activeAgentsCount(
        devices: [PairedDevice], activeCore: String?, selectedProject: SidebarProject?
    ) -> Int {
        if let activeCore {
            guard let view = Hub.shared.live(activeCore).view else { return 0 }
            let projectId = selectedProject?.primaryProject?.id
            return view.inbox.agents.filter { agent in
                agent.chief != true && agent.snoozedUntil == nil && agent.settledAt == nil
                    && (projectId == nil || agent.project == projectId)
            }
            .count
        }
        var seen = Set<String>()
        for device in devices {
            guard let view = Hub.shared.live(device.core).view else { continue }
            let allowed = selectedProject?.projectIdsByCore[device.core]
            for agent in view.inbox.agents {
                guard agent.chief != true, agent.snoozedUntil == nil, agent.settledAt == nil else { continue }
                if selectedProject != nil {
                    guard let projectId = agent.project, allowed?.contains(projectId) == true else { continue }
                }
                seen.insert(agent.agentId)
            }
        }
        return seen.count
    }

    static func asksDevices(_ devices: [PairedDevice]) -> [PairedDevice] {
        guard devices.count > 1 else { return devices }
        let reached = devices.filter { device in
            if case .closed = Hub.shared.live(device.core).status { return false }
            return true
        }
        return reached.isEmpty ? devices : reached
    }

    static func nextSnoozeExpiryMs(
        devices: [PairedDevice], activeCore: String?, now: Date = Date()
    ) -> Int? {
        let targets = activeCore.map { core in devices.filter { $0.core == core } } ?? asksDevices(devices)
        return
            targets
            .flatMap { HostCalls.of($0.core).snoozed(in: nil, now: now) }
            .compactMap(\.snoozedUntil)
            .min()
    }

    static func pendingAsksCount(
        devices: [PairedDevice], activeCore: String?, selectedProject: SidebarProject?, now: Date = Date()
    ) -> Int {
        if let activeCore {
            let view = Hub.shared.live(activeCore).view
            let calls = HostCalls.of(activeCore)
            if let project = selectedProject?.primaryProject {
                return view?.calls != nil ? calls.open(in: project, now: now).count : (project.calls ?? 0)
            }
            return calls.open(in: nil, now: now).count
        }
        let targets = asksDevices(devices)
        if let selectedProject {
            return targets.reduce(0) { sum, device in
                let paths = selectedProject.pathsByCore[device.core] ?? []
                let ids = selectedProject.projectIdsByCore[device.core] ?? []
                guard !paths.isEmpty || !ids.isEmpty else { return sum }
                let open = HostCalls.of(device.core).open(in: nil, now: now)
                return sum + open.filter { paths.contains($0.project) || ids.contains($0.project) }.count
            }
        }
        return targets.reduce(0) { $0 + HostCalls.of($1.core).open(in: nil, now: now).count }
    }

    static func artifactsCount(devices: [PairedDevice], activeCore: String?) -> Int {
        if let activeCore {
            return HostArtifacts.of(activeCore).items.count
        }
        var keys = Set<String>()
        for device in devices {
            for item in HostArtifacts.of(device.core).items {
                keys.insert("\(device.core):\(item.id)")
            }
        }
        return keys.count
    }

    static func hosts(
        devices: [PairedDevice],
        accountHosts: [WireDevice],
        unpaired: [WireDevice],
        selectedCore: String?
    ) -> [SidebarHost] {
        var rows: [(host: SidebarHost, order: Int)] = []
        rows.reserveCapacity(devices.count + unpaired.count)
        for device in devices {
            let live = Hub.shared.live(device.core)
            let status = HostStatus(live, device: device)
            let showOnline = status.online || (status.stale && live.quietReconnect)
            let connecting = !showOnline && status.connecting && status.problem == nil
            let dotState: SidebarHostDotState = showOnline ? .online : connecting ? .connecting : .offline
            let onAccount = accountHosts.first { $0.key == device.core }
            let name = onAccount.map(\.name).flatMap { $0.isEmpty ? nil : $0 } ?? device.displayName
            let hostKind = resolveHostKind(
                viewKind: live.view?.hostKind, infoKind: live.host?.kind, savedKind: device.hostKind)
            let agentCount =
                live.view?.inbox.agents.filter {
                    $0.chief != true && $0.snoozedUntil == nil && $0.settledAt == nil
                }.count ?? 0
            rows.append(
                (
                    SidebarHost(
                        core: device.core,
                        name: name,
                        hostKind: hostKind,
                        dotState: dotState,
                        agentCount: agentCount,
                        selected: selectedCore == device.core
                    ),
                    rows.count
                ))
        }
        for host in unpaired {
            let isJoining: Bool =
                if case .joining = HostJoins.shared.states[host.key] { true } else { false }
            rows.append(
                (
                    SidebarHost(
                        core: host.key,
                        name: host.name,
                        hostKind: host.hostKind,
                        dotState: isJoining ? .connecting : .offline,
                        agentCount: 0,
                        selected: selectedCore == host.key
                    ),
                    rows.count
                ))
        }
        return rows.sorted { ($0.host.dotState.rawValue, $0.order) < ($1.host.dotState.rawValue, $1.order) }
            .map(\.host)
    }

    static func searchAgents(devices: [PairedDevice], activeCore: String?) -> [SidebarSearchAgent] {
        let targets = activeCore.map { core in devices.filter { $0.core == core } } ?? devices
        var seen = Set<String>()
        var results: [SidebarSearchAgent] = []
        for device in targets {
            guard let view = Hub.shared.live(device.core).view else { continue }
            let projectNames = Dictionary(
                view.workspace.projects.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
            for agent in view.inbox.agents {
                guard agent.snoozedUntil == nil, agent.settledAt == nil, agent.session == nil else { continue }
                let dedupeKey = "\(device.core):\(agent.agentId)"
                guard seen.insert(dedupeKey).inserted else { continue }
                let isChief = agent.chief == true
                let title = isChief ? CallWords.chiefRole : agent.title
                let rawName = isChief ? (agent.name ?? "Chief") : (agent.name ?? "")
                results.append(
                    SidebarSearchAgent(
                        core: device.core,
                        agentId: agent.agentId,
                        title: title,
                        name: rawName,
                        provider: agent.cli,
                        chief: isChief,
                        projectName: agent.project.flatMap { projectNames[$0] },
                        turn: agent.turn
                    ))
            }
        }
        return results
    }

    static func searchRecents(
        devices: [PairedDevice], accountHosts: [WireDevice], activeCore: String?
    ) -> [SidebarSearchRecent] {
        let targets = activeCore.map { core in devices.filter { $0.core == core } } ?? devices
        var results: [SidebarSearchRecent] = []
        for device in targets {
            guard let view = Hub.shared.live(device.core).view else { continue }
            let projectNames = Dictionary(
                view.workspace.projects.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
            let onAccount = accountHosts.first { $0.key == device.core }
            let hostName = onAccount.map(\.name).flatMap { $0.isEmpty ? nil : $0 } ?? device.displayName
            for chat in view.recent where chat.agentId == nil {
                results.append(
                    SidebarSearchRecent(
                        core: device.core,
                        hostName: hostName,
                        fullAccess: device.access == .full,
                        chatId: chat.id,
                        title: chat.title,
                        provider: chat.provider,
                        projectName: projectNames[chat.project],
                        activeAt: chat.activeAt
                    ))
            }
        }
        return results.sorted { $0.activeAt > $1.activeAt }
    }

    private static func distinctCrew(from agents: [AgentShown]) -> [String] {
        var seen = Set<String>()
        var result: [String] = []
        for agent in agents {
            let key = agent.cli.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            guard !key.isEmpty, Icons.mark(key) != nil, seen.insert(key).inserted else { continue }
            result.append(agent.cli)
            if result.count == 3 { break }
        }
        return result
    }

    private static func resolveStanding(
        projectStanding: ProjectStanding?,
        asksCount: Int,
        agents: [AgentShown]
    ) -> ProjectSidebarStanding {
        let hasBlocked =
            asksCount > 0 || projectStanding == .needsYou
            || agents.contains { $0.group == .blocked || $0.turn?.state == .needsYou }
        if hasBlocked {
            return .needsYou(max(asksCount, 1))
        }
        let isWorking =
            projectStanding == .atWork
            || agents.contains { $0.group == .working || $0.turn?.state == .working || $0.turn?.state == .waiting }
        if isWorking {
            return .working
        }
        let hasDone = agents.contains {
            $0.group == .done || ($0.turn?.state == .done && $0.turn?.seen != true) || $0.unread
        }
        if hasDone {
            return .done
        }
        return .quiet
    }

    private static func standingRank(_ project: ProjectInfo) -> Int {
        switch project.standing {
        case .needsYou: 0
        case .atWork: 1
        case .atRest, .unknown, nil: 2
        }
    }

    private static func unifiedProjects(devices: [PairedDevice]) -> [SidebarProject] {
        struct Group {
            let key: String
            var name: String
            var org: ProjectOrg?
            var rank: Int
            var chiefCount: Int
            var hasOwner: Bool
            var primaryProject: ProjectInfo
            let firstHostIndex: Int
            let firstProjectIndex: Int
            var pathsByCore: [String: Set<String>]
            var projectIdsByCore: [String: Set<String>]
            var openAgentIds: Set<String>
            var openAgents: [AgentShown]
            var fallbackCount: Int
            var hasNeedsYou: Bool
            var hasWorking: Bool
        }

        var groups: [Group] = []
        var byFoldKey: [String: Int] = [:]

        for (hostIndex, device) in devices.enumerated() {
            guard let view = Hub.shared.live(device.core).view else { continue }
            var openAgentsByProject: [String: [AgentShown]] = [:]
            for agent in view.inbox.agents {
                guard agent.chief != true, agent.snoozedUntil == nil, agent.settledAt == nil,
                    let projectId = agent.project
                else { continue }
                openAgentsByProject[projectId, default: []].append(agent)
            }
            for (projectIndex, project) in view.workspace.shownProjects.enumerated() {
                let foldKey = project.foldKey
                let org = view.workspace.org(of: project)
                let rank = standingRank(project)
                let projectAgents = openAgentsByProject[project.id] ?? []
                let openIds = Set(projectAgents.map(\.agentId))
                let isOwner = project.chief != nil && project.chiefHome == nil
                let chiefCount = project.chiefCount ?? 0
                let needsYou = project.standing == .needsYou
                let working = project.standing == .atWork

                if let foldKey, let existingIdx = byFoldKey[foldKey] {
                    if rank < groups[existingIdx].rank { groups[existingIdx].rank = rank }
                    if isOwner && (!groups[existingIdx].hasOwner || chiefCount > groups[existingIdx].chiefCount) {
                        groups[existingIdx].name = project.name
                        groups[existingIdx].primaryProject = project
                        groups[existingIdx].chiefCount = chiefCount
                        groups[existingIdx].hasOwner = true
                    }
                    groups[existingIdx].org = ProjectOrg.better(groups[existingIdx].org, org)
                    groups[existingIdx].pathsByCore[device.core, default: []].insert(project.path)
                    groups[existingIdx].projectIdsByCore[device.core, default: []].insert(project.id)
                    groups[existingIdx].openAgentIds.formUnion(openIds)
                    groups[existingIdx].openAgents.append(contentsOf: projectAgents)
                    groups[existingIdx].fallbackCount = max(groups[existingIdx].fallbackCount, project.agents ?? 0)
                    groups[existingIdx].hasNeedsYou = groups[existingIdx].hasNeedsYou || needsYou
                    groups[existingIdx].hasWorking = groups[existingIdx].hasWorking || working
                } else {
                    let key = foldKey ?? "\(device.core):\(project.id)"
                    let group = Group(
                        key: key,
                        name: project.name,
                        org: org,
                        rank: rank,
                        chiefCount: chiefCount,
                        hasOwner: isOwner,
                        primaryProject: project,
                        firstHostIndex: hostIndex,
                        firstProjectIndex: projectIndex,
                        pathsByCore: [device.core: [project.path]],
                        projectIdsByCore: [device.core: [project.id]],
                        openAgentIds: openIds,
                        openAgents: projectAgents,
                        fallbackCount: project.agents ?? 0,
                        hasNeedsYou: needsYou,
                        hasWorking: working
                    )
                    if let foldKey { byFoldKey[foldKey] = groups.count }
                    groups.append(group)
                }
            }
        }

        groups.sort {
            ($0.rank, $0.firstHostIndex, $0.firstProjectIndex) < ($1.rank, $1.firstHostIndex, $1.firstProjectIndex)
        }
        let asksTargets = asksDevices(devices)
        return groups.map { group in
            let asksCount = asksTargets.reduce(0) { sum, device in
                let paths = group.pathsByCore[device.core] ?? []
                let ids = group.projectIdsByCore[device.core] ?? []
                guard !paths.isEmpty || !ids.isEmpty else { return sum }
                let open = HostCalls.of(device.core).open(in: nil)
                return sum + open.filter { paths.contains($0.project) || ids.contains($0.project) }.count
            }
            var artifactKeys = Set<String>()
            for device in devices {
                let paths = group.pathsByCore[device.core] ?? []
                let ids = group.projectIdsByCore[device.core] ?? []
                guard !paths.isEmpty || !ids.isEmpty else { continue }
                for item in HostArtifacts.of(device.core).items {
                    guard let itemProject = item.project,
                        paths.contains(itemProject) || ids.contains(itemProject)
                    else { continue }
                    artifactKeys.insert("\(device.core):\(item.id)")
                }
            }
            let combinedStanding: ProjectStanding? =
                group.hasNeedsYou ? .needsYou : group.hasWorking ? .atWork : nil
            return SidebarProject(
                key: group.key,
                name: group.name,
                org: group.org,
                agentCount: max(0, max(group.openAgentIds.count, group.fallbackCount)),
                asksCount: asksCount,
                artifactsCount: artifactKeys.count,
                crew: distinctCrew(from: group.openAgents),
                standing: resolveStanding(
                    projectStanding: combinedStanding,
                    asksCount: asksCount,
                    agents: group.openAgents
                ),
                pathsByCore: group.pathsByCore,
                projectIdsByCore: group.projectIdsByCore,
                primaryProject: group.primaryProject
            )
        }
    }
}

struct ProjectGlyph: View {
    @Environment(\.palette) private var palette
    let org: ProjectOrg?
    var plain = false
    let size: CGFloat

    var body: some View {
        if let shared = org?.org, !plain {
            let hue = Self.orgHue(shared.id)
            let letter = String(shared.name.prefix(1)).uppercased()
            let logo = shared.logo.flatMap { OrgLogos.shared.logos[$0] }
            Group {
                if let logo {
                    Image(uiImage: logo)
                        .resizable()
                        .scaledToFill()
                        .accessibilityLabel(shared.name)
                } else {
                    Text(letter)
                        .font(Theme.ui(size * 0.54, .semibold))
                        .foregroundStyle(Self.hslColor(hue: hue, saturation: 0.6, lightness: 0.68, alpha: 1))
                }
            }
            .frame(width: size, height: size)
            .background(logo == nil ? Self.hslColor(hue: hue, saturation: 0.5, lightness: 0.5, alpha: 0.2) : .clear)
            .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
            .task(id: shared.logo) {
                if let wanted = shared.logo, !wanted.isEmpty { OrgLogos.shared.want(wanted) }
            }
            .opacity(faded)
        } else {
            IconView(icon: Icons.folder, size: size)
                .foregroundStyle(palette.live)
                .opacity(faded)
        }
    }

    private var faded: Double { org?.access.isOver == true ? 0.45 : 1 }

    private static func orgHue(_ key: String) -> Double {
        var hash: UInt32 = 0
        for scalar in key.unicodeScalars {
            hash = hash &* 31 &+ scalar.value
        }
        return Double(hash % 360) / 360.0
    }

    private static func hslColor(hue: Double, saturation: Double, lightness: Double, alpha: Double) -> Color {
        let c = (1 - abs(2 * lightness - 1)) * saturation
        let x = c * (1 - abs((hue * 6).truncatingRemainder(dividingBy: 2) - 1))
        let m = lightness - c / 2
        let (r, g, b): (Double, Double, Double) =
            switch hue * 6 {
            case 0..<1: (c, x, 0)
            case 1..<2: (x, c, 0)
            case 2..<3: (0, c, x)
            case 3..<4: (0, x, c)
            case 4..<5: (x, 0, c)
            default: (c, 0, x)
            }
        return Color(red: r + m, green: g + m, blue: b + m, opacity: alpha)
    }
}

struct ActiveProjectScopeBar: View {
    @Environment(\.palette) private var palette
    let project: SidebarProject
    let onOpenSidebar: () -> Void
    let onClear: () -> Void

    var body: some View {
        HStack {
            HStack(spacing: 6) {
                Button {
                    Haptics.tap()
                    onOpenSidebar()
                } label: {
                    HStack(spacing: 6) {
                        ProjectGlyph(org: project.org, size: 14)
                        Text(project.name)
                            .font(Theme.ui(13, .medium))
                            .foregroundStyle(palette.ink)
                            .lineLimit(1)
                    }
                    .padding(.leading, 9)
                    .frame(height: 30)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())

                Button {
                    Haptics.tap()
                    onClear()
                } label: {
                    IconView(icon: Icons.close, size: 12)
                        .foregroundStyle(palette.tertiary)
                        .frame(width: 26, height: 30)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Clear project filter")
            }
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(palette.raised))
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(palette.border, lineWidth: 1)
            )
            Spacer()
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 8)
    }
}

struct SidebarSectionLabel: View {
    @Environment(\.palette) private var palette
    let title: String
    var topPadding: CGFloat = 6

    init(_ title: String, topPadding: CGFloat = 6) {
        self.title = title
        self.topPadding = topPadding
    }

    var body: some View {
        HStack(spacing: 10) {
            Text(title)
                .font(Theme.ui(11, .medium))
                .tracking(1.76)
                .foregroundStyle(palette.tertiary)
            Hairline(color: palette.border)
        }
        .padding(.horizontal, 18)
        .padding(.top, topPadding)
        .padding(.bottom, 4)
        .frame(height: 24 + topPadding, alignment: .center)
    }
}

struct SidebarProjectTrailing: View {
    @Environment(\.palette) private var palette
    let project: SidebarProject

    var body: some View {
        HStack(spacing: 8) {
            if let word = project.org?.access.word {
                Text(verbatim: word)
                    .font(Theme.ui(12.5))
                    .foregroundStyle(palette.tertiary)
                    .lineLimit(1)
                    .fixedSize()
            }
            if !project.crew.isEmpty {
                HStack(spacing: 5) {
                    ForEach(Array(project.crew.enumerated()), id: \.offset) { _, provider in
                        AgentMark(provider: provider, size: 16)
                    }
                }
            }
            if project.standing != .quiet || !project.crew.isEmpty {
                standingMark
                    .frame(minWidth: 22, alignment: .trailing)
            }
        }
    }

    @ViewBuilder
    private var standingMark: some View {
        switch project.standing {
        case .needsYou(let count):
            HStack(spacing: 2) {
                if count > 1 {
                    Text("\(count)")
                        .font(Theme.ui(12.5, .medium))
                        .monospacedDigit()
                        .foregroundStyle(palette.warn)
                }
                NeedsYou()
            }
        case .working:
            Working()
        case .done:
            Dot(color: palette.accent, size: 7)
                .frame(width: 16, height: 16)
        case .quiet:
            EmptyView()
        }
    }
}

private enum HomeSidebarMetrics {
    static let glide: Animation = .timingCurve(0.22, 0.9, 0.24, 1, duration: 0.34)
    static let maxDrawerWidth: CGFloat = 340
    static let edgeWidth: CGFloat = 28
}

struct HomeSidebarOverlay<Content: View>: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    @Binding var open: Bool
    let section: HomeSection
    let data: HomeSidebarData
    let gestureEnabled: Bool
    let onSelectSection: (HomeSection) -> Void
    let onSelectProject: (String?) -> Void
    let onSelectHost: (String?) -> Void
    let onNewChat: (() -> Void)?
    let onOpenHosts: () -> Void
    let onOpenSettings: () -> Void
    @ViewBuilder var content: Content

    @State private var dragDelta: CGFloat = 0
    @State private var dragging = false
    @State private var searchOpen = false
    @State private var searchQuery = ""
    @FocusState private var searchFocused: Bool

    var body: some View {
        GeometryReader { geo in
            let drawerWidth = min(geo.size.width * 0.82, HomeSidebarMetrics.maxDrawerWidth)
            let baseProgress: CGFloat = open ? 1 : 0
            let progress = min(1, max(0, baseProgress + dragDelta / max(1, drawerWidth)))
            let visible = open || dragging || progress > 0.001

            ZStack(alignment: .leading) {
                content
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .allowsHitTesting(!open)
                    .simultaneousGesture(
                        openEdgeDragGesture(drawerWidth: drawerWidth),
                        including: gestureEnabled && !open ? .gesture : .none
                    )

                if visible {
                    Color.black
                        .opacity(0.62 * Double(progress))
                        .ignoresSafeArea()
                        .onTapGesture {
                            Haptics.tap()
                            settle(shouldOpen: false)
                        }
                        .gesture(closeDragGesture(drawerWidth: drawerWidth))
                        .zIndex(8)

                    drawerPanel(width: drawerWidth)
                        .offset(x: (progress - 1) * drawerWidth)
                        .gesture(closeDragGesture(drawerWidth: drawerWidth))
                        .zIndex(9)
                }
            }
            .animation(dragging || still ? nil : HomeSidebarMetrics.glide, value: open)
        }
        .onChange(of: open) { _, isOpen in
            if !isOpen {
                searchFocused = false
                searchOpen = false
                searchQuery = ""
            }
        }
    }

    private func openEdgeDragGesture(drawerWidth: CGFloat) -> some Gesture {
        DragGesture(minimumDistance: 16, coordinateSpace: .local)
            .onChanged { value in
                guard gestureEnabled, !open else { return }
                if !dragging {
                    guard value.startLocation.x <= HomeSidebarMetrics.edgeWidth,
                        value.translation.width > 12,
                        value.translation.width > abs(value.translation.height) * 1.2
                    else { return }
                    dragging = true
                }
                dragDelta = max(0, value.translation.width)
            }
            .onEnded { value in
                guard dragging else { return }
                let predicted = value.predictedEndTranslation.width
                let shouldOpen =
                    predicted > drawerWidth * 0.4 || value.translation.width > drawerWidth * 0.35
                settle(shouldOpen: shouldOpen)
            }
    }

    private func closeDragGesture(drawerWidth: CGFloat) -> some Gesture {
        DragGesture(minimumDistance: 10)
            .onChanged { value in
                dragging = true
                dragDelta = min(0, value.translation.width)
            }
            .onEnded { value in
                let predicted = value.predictedEndTranslation.width
                let shouldClose =
                    predicted < -drawerWidth * 0.35 || value.translation.width < -drawerWidth * 0.3
                settle(shouldOpen: !shouldClose)
            }
    }

    private func settle(shouldOpen: Bool) {
        let changed = shouldOpen != open
        if changed { Haptics.tap() }
        if !shouldOpen { searchFocused = false }
        if still {
            dragging = false
            dragDelta = 0
            open = shouldOpen
        } else {
            withAnimation(HomeSidebarMetrics.glide) {
                dragging = false
                dragDelta = 0
                open = shouldOpen
            }
        }
    }

    private func drawerPanel(width: CGFloat) -> some View {
        let surface = blendColor(palette.ground, palette.raised, fraction: 0.35)
        return VStack(alignment: .leading, spacing: 0) {
            drawerHeader(surface: surface)

            if searchOpen {
                HomeSidebarSearchView(
                    query: searchQuery,
                    projects: data.projects,
                    agents: data.searchAgents,
                    recents: data.searchRecents,
                    onSelectProject: { key in
                        onSelectProject(key)
                        searchFocused = false
                        searchOpen = false
                        searchQuery = ""
                    },
                    onOpenAgent: { core, agentId in
                        settle(shouldOpen: false)
                        Router.shared.push(.chat(core: core, agent: agentId))
                    },
                    onDismissDrawer: {
                        settle(shouldOpen: false)
                    }
                )
                .frame(maxHeight: .infinity)
            } else {
                drawerNormalBody
                    .frame(maxHeight: .infinity)
            }

            drawerFooter(surface: surface)
        }
        .frame(width: width, alignment: .leading)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(surface.ignoresSafeArea())
        .overlay(alignment: .trailing) {
            Rectangle()
                .fill(palette.borderStrong.opacity(0.72))
                .frame(width: 1)
                .ignoresSafeArea()
        }
        .shadow(color: .black.opacity(0.55), radius: 28, x: 10, y: 0)
    }

    @ViewBuilder
    private func drawerHeader(surface: Color) -> some View {
        if searchOpen {
            HStack(spacing: 8) {
                IconView(icon: Icons.search, size: 17)
                    .foregroundStyle(palette.tertiary)
                TextField(
                    "",
                    text: $searchQuery,
                    prompt: Text("Projects, agents, chats").foregroundStyle(palette.inkFaint)
                )
                .font(Theme.ui(15))
                .foregroundStyle(palette.ink)
                .tint(palette.accent)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
                .submitLabel(.search)
                .focused($searchFocused)
                Button {
                    Haptics.tap()
                    searchQuery = ""
                    searchFocused = false
                    searchOpen = false
                } label: {
                    IconView(icon: Icons.close, size: 17)
                        .foregroundStyle(palette.tertiary)
                        .frame(width: 36, height: 36)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Close search")
            }
            .padding(.leading, 12)
            .padding(.trailing, 4)
            .frame(height: 44)
            .background(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .fill(blendColor(surface, palette.raised, fraction: 0.72))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(
                        searchFocused ? palette.borderSelected : palette.borderStrong.opacity(0.6),
                        lineWidth: 1)
            )
            .padding(.horizontal, 12)
            .frame(height: 54, alignment: .center)
        } else {
            HStack(spacing: 10) {
                IconView(icon: Icons.brand, size: 22)
                    .foregroundStyle(palette.accent)
                Text("Sikemux")
                    .font(Theme.ui(17, .semibold))
                    .tracking(-0.3)
                    .foregroundStyle(palette.ink)
                Spacer()
                Button {
                    Haptics.tap()
                    searchOpen = true
                    searchFocused = true
                } label: {
                    IconView(icon: Icons.search, size: 19)
                        .foregroundStyle(palette.secondary)
                        .frame(width: 44, height: 44)
                        .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Search projects, agents, and chats")
            }
            .padding(.leading, 18)
            .padding(.trailing, 6)
            .frame(height: 54, alignment: .center)
        }
    }

    private var drawerNormalBody: some View {
        ScrollView(showsIndicators: false) {
            VStack(alignment: .leading, spacing: 0) {
                SidebarSectionLabel("PROJECTS", topPadding: 6)

                allProjectsRow
                if data.selectedProjectKey == nil {
                    treeChildren(
                        agentsCount: data.allAgentsCount,
                        asksCount: data.allAsksCount,
                        artifactsCount: data.allArtifactsCount
                    )
                }

                SidebarOrgs(projects: data.projects) { project, underHeading in
                    let selected = data.selectedProjectKey == project.key
                    projectRow(project, selected: selected, plain: underHeading)
                    if selected {
                        treeChildren(
                            agentsCount: project.agentCount,
                            asksCount: project.asksCount,
                            artifactsCount: project.artifactsCount
                        )
                    }
                }

                if !data.hosts.isEmpty {
                    hostsHeader
                    ForEach(data.hosts) { host in
                        hostRow(host)
                    }
                }
            }
            .padding(.bottom, 16)
        }
    }

    private var allProjectsRow: some View {
        let selected = data.selectedProjectKey == nil
        return Button {
            Haptics.select()
            if selected {
                settle(shouldOpen: false)
            } else {
                onSelectProject(nil)
            }
        } label: {
            HStack(spacing: 12) {
                IconView(icon: Icons.stack, size: 17)
                    .foregroundStyle(selected ? palette.ink : palette.secondary)
                Text("All projects")
                    .font(Theme.ui(14.5, .medium))
                    .tracking(-0.15)
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if data.allAgentsCount > 0 {
                    countText(data.allAgentsCount)
                }
            }
            .padding(.horizontal, 10)
            .frame(height: 44)
            .background(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(selected ? palette.active : .clear)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .modifier(TreeLines(depth: 0, lines: [], open: selected))
        .padding(.horizontal, 8)
        .accessibilityAddTraits(selected ? [.isSelected, .isButton] : .isButton)
    }

    private func projectRow(_ project: SidebarProject, selected: Bool, plain: Bool) -> some View {
        Button {
            Haptics.select()
            if selected {
                settle(shouldOpen: false)
            } else {
                onSelectProject(project.key)
            }
        } label: {
            HStack(spacing: 12) {
                ProjectGlyph(org: project.org, plain: plain, size: 17)
                SidebarProjectName(name: project.name)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                SidebarProjectTrailing(project: project)
            }
            .padding(.horizontal, 10)
            .frame(height: 44)
            .background(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(selected ? palette.active : .clear)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .modifier(TreeLines(depth: 0, lines: [], open: selected))
        .padding(.horizontal, 8)
        .accessibilityAddTraits(selected ? [.isSelected, .isButton] : .isButton)
    }

    @ViewBuilder
    private func treeChildren(agentsCount: Int, asksCount: Int, artifactsCount: Int) -> some View {
        treeChildRow(section: .agents, count: agentsCount, isAsks: false, isLast: false)
        treeChildRow(section: .asks, count: asksCount, isAsks: true, isLast: false)
        treeChildRow(section: .artifacts, count: artifactsCount, isAsks: false, isLast: true)
    }

    private func treeChildRow(
        section item: HomeSection, count: Int, isAsks: Bool, isLast: Bool
    ) -> some View {
        let active = section == item
        let tint = active ? palette.accent : palette.secondary
        return Button {
            Haptics.select()
            onSelectSection(item)
            settle(shouldOpen: false)
        } label: {
            HStack(spacing: 10) {
                IconView(icon: item.icon, size: 16)
                    .foregroundStyle(tint)
                Text(item.title)
                    .font(Theme.ui(14, .medium))
                    .tracking(-0.1)
                    .foregroundStyle(tint)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if isAsks && count > 0 {
                    HStack(spacing: 2) {
                        Text("\(count)")
                            .font(Theme.ui(12.5, .medium))
                            .monospacedDigit()
                            .foregroundStyle(palette.warn)
                        NeedsYou()
                    }
                } else if count > 0 {
                    countText(count)
                }
            }
            .padding(.leading, 10)
            .padding(.trailing, 10)
            .frame(height: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .modifier(TreeLines(depth: 1, lines: [isLast ? .corner : .tick]))
        .padding(.horizontal, 8)
        .accessibilityAddTraits(active ? [.isSelected, .isButton] : .isButton)
    }

    private var hostsHeader: some View {
        let allSelected = !data.hosts.contains { $0.selected }
        return HStack(spacing: 8) {
            Text("HOSTS")
                .font(Theme.ui(11, .medium))
                .tracking(1.76)
                .foregroundStyle(palette.tertiary)
            Hairline(color: palette.border)
            if !data.singleHost {
                Button {
                    Haptics.select()
                    onSelectHost(nil)
                } label: {
                    Text("All")
                        .font(Theme.ui(11.5, .medium))
                        .foregroundStyle(allSelected ? palette.ink : palette.tertiary)
                        .padding(.horizontal, 8)
                        .frame(height: 22)
                        .background(
                            RoundedRectangle(cornerRadius: 6, style: .continuous)
                                .fill(allSelected ? palette.active : .clear)
                        )
                        .contentShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("All hosts")
                .accessibilityAddTraits(allSelected ? [.isSelected, .isButton] : .isButton)
            }
            Button {
                Haptics.tap()
                settle(shouldOpen: false)
                onOpenHosts()
            } label: {
                IconView(icon: Icons.more, size: 16)
                    .foregroundStyle(palette.tertiary)
                    .frame(width: 30, height: 30)
                    .contentShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
            }
            .buttonStyle(PressFade())
            .accessibilityLabel("Manage hosts")
        }
        .padding(.leading, 18)
        .padding(.trailing, 12)
        .padding(.top, 16)
        .padding(.bottom, 4)
    }

    private func hostRow(_ host: SidebarHost) -> some View {
        let highlighted = !data.singleHost && host.selected
        return Button {
            Haptics.select()
            if data.singleHost {
                settle(shouldOpen: false)
                onOpenHosts()
            } else {
                onSelectHost(host.selected ? nil : host.core)
            }
        } label: {
            HStack(spacing: 12) {
                IconView(icon: host.hostKind.icon, size: 17)
                    .foregroundStyle(palette.host)
                Text(host.name)
                    .font(Theme.ui(14.5, .medium))
                    .tracking(-0.15)
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text(host.metaText)
                    .font(Theme.ui(13))
                    .monospacedDigit()
                    .foregroundStyle(palette.tertiary)
                Dot(color: hostDotColor(host.dotState), size: 7)
                    .frame(width: 16, height: 16)
            }
            .padding(.horizontal, 10)
            .frame(height: 44)
            .background(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(highlighted ? palette.active : .clear)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .padding(.horizontal, 8)
        .accessibilityAddTraits(highlighted ? [.isSelected, .isButton] : .isButton)
    }

    private func hostDotColor(_ state: SidebarHostDotState) -> Color {
        switch state {
        case .online: palette.live
        case .connecting: palette.warn
        case .offline: palette.rest
        }
    }

    private func drawerFooter(surface: Color) -> some View {
        VStack(spacing: 0) {
            Hairline(color: palette.border)
            HStack(spacing: 4) {
                Button {
                    guard let onNewChat else { return }
                    Haptics.tap()
                    settle(shouldOpen: false)
                    onNewChat()
                } label: {
                    HStack(spacing: 8) {
                        IconView(icon: Icons.plus, size: 18)
                            .foregroundStyle(palette.accent)
                        Text("New chat")
                            .font(Theme.ui(15, .semibold))
                            .tracking(-0.15)
                            .foregroundStyle(palette.ink)
                    }
                    .frame(maxWidth: .infinity)
                    .frame(height: 48)
                    .background(
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .fill(palette.raised)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .strokeBorder(palette.borderStrong.opacity(0.65), lineWidth: 1)
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .disabled(onNewChat == nil)
                .opacity(onNewChat == nil ? 0.45 : 1)
                .padding(.trailing, 4)

                Button {
                    Haptics.select()
                    onSelectProject(nil)
                    onSelectSection(.asks)
                    settle(shouldOpen: false)
                } label: {
                    ZStack(alignment: .topTrailing) {
                        IconView(icon: Icons.bell, size: 20)
                            .foregroundStyle(data.totalAsksCount > 0 ? palette.warn : palette.secondary)
                            .frame(width: 48, height: 48)
                        if data.totalAsksCount > 0 {
                            Text(data.totalAsksCount > 99 ? "99+" : "\(data.totalAsksCount)")
                                .font(Theme.ui(10.5, .semibold))
                                .monospacedDigit()
                                .foregroundStyle(palette.ground)
                                .padding(.horizontal, 4.5)
                                .frame(minWidth: 17, minHeight: 17)
                                .background(Capsule().fill(palette.warn))
                                .overlay(Capsule().stroke(surface, lineWidth: 2.5))
                                .offset(x: -4, y: 5)
                        }
                    }
                    .frame(width: 48, height: 48)
                    .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
                .buttonStyle(PressFade())
                .accessibilityLabel(
                    data.totalAsksCount > 0
                        ? String(localized: "Asks, \(data.totalAsksCount) waiting")
                        : String(localized: "Asks")
                )

                Button {
                    Haptics.tap()
                    settle(shouldOpen: false)
                    onOpenSettings()
                } label: {
                    IconView(icon: Icons.settings, size: 20)
                        .foregroundStyle(palette.secondary)
                        .frame(width: 48, height: 48)
                        .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Settings")
            }
            .padding(.top, 10)
            .padding(.bottom, 6)
            .padding(.leading, 12)
            .padding(.trailing, 8)
        }
        .background(surface)
    }

    private func countText(_ count: Int) -> some View {
        Text("\(count)")
            .font(Theme.ui(13))
            .monospacedDigit()
            .foregroundStyle(palette.tertiary)
    }
}

func blendColor(_ from: Color, _ to: Color, fraction: CGFloat) -> Color {
    let t = min(1, max(0, fraction))
    var r1: CGFloat = 0
    var g1: CGFloat = 0
    var b1: CGFloat = 0
    var a1: CGFloat = 0
    var r2: CGFloat = 0
    var g2: CGFloat = 0
    var b2: CGFloat = 0
    var a2: CGFloat = 0
    UIColor(from).getRed(&r1, green: &g1, blue: &b1, alpha: &a1)
    UIColor(to).getRed(&r2, green: &g2, blue: &b2, alpha: &a2)
    return Color(
        red: r1 + (r2 - r1) * t,
        green: g1 + (g2 - g1) * t,
        blue: b1 + (b2 - b1) * t,
        opacity: a1 + (a2 - a1) * t
    )
}
