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

struct SidebarProject: Identifiable, Hashable {
    let key: String
    let name: String
    let shared: SharedOrg?
    let agentCount: Int
    let pathsByCore: [String: Set<String>]
    let projectIdsByCore: [String: Set<String>]
    let primaryProject: ProjectInfo?

    var id: String { key }
}

struct HomeSidebarData {
    let agentsCount: Int
    let asksCount: Int
    let artifactsCount: Int
    let projects: [SidebarProject]
    let selectedProjectKey: String?
    let hostsSummary: String
}

@MainActor
enum HomeSidebarBuilder {
    static func projects(devices: [PairedDevice], activeCore: String?) -> [SidebarProject] {
        if let activeCore {
            guard let view = Hub.shared.live(activeCore).view else { return [] }
            let counts = openAgentCounts(view)
            return view.workspace.projects.map { project in
                let count = counts[project.id] ?? max(0, project.agents ?? 0)
                return SidebarProject(
                    key: project.id,
                    name: project.name,
                    shared: project.shared,
                    agentCount: count,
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
                if let selectedProject {
                    guard let projectId = agent.project, allowed?.contains(projectId) == true else { continue }
                    _ = selectedProject
                }
                seen.insert(agent.agentId)
            }
        }
        return seen.count
    }

    static func pendingAsksCount(
        devices: [PairedDevice], activeCore: String?, selectedProject: SidebarProject?
    ) -> Int {
        if let activeCore {
            let calls = HostCalls.of(activeCore)
            if let project = selectedProject?.primaryProject {
                return project.calls ?? calls.open(in: project).count
            }
            return calls.open(in: nil).count
        }
        if let selectedProject {
            return devices.reduce(0) { sum, device in
                let paths = selectedProject.pathsByCore[device.core] ?? []
                let ids = selectedProject.projectIdsByCore[device.core] ?? []
                guard !paths.isEmpty || !ids.isEmpty else { return sum }
                let open = HostCalls.of(device.core).open(in: nil)
                return sum + open.filter { paths.contains($0.project) || ids.contains($0.project) }.count
            }
        }
        return devices.reduce(0) { $0 + HostCalls.of($1.core).open(in: nil).count }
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

    static func hostsSummary(devices: [PairedDevice], unpairedCount: Int) -> String {
        let total = devices.count + unpairedCount
        if total <= 1 {
            guard let only = devices.first else { return String(localized: "Offline") }
            let live = Hub.shared.live(only.core)
            let status = HostStatus(live, device: only)
            let showOnline = status.online || (status.stale && live.quietReconnect)
            let connecting = !showOnline && status.connecting && status.problem == nil
            if showOnline { return String(localized: "Online") }
            if connecting { return String(localized: "Connecting…") }
            return String(localized: "Offline")
        }
        let online = devices.filter { device in
            let live = Hub.shared.live(device.core)
            let status = HostStatus(live, device: device)
            return status.online || (status.stale && live.quietReconnect)
        }
        .count
        return String(localized: "\(online) of \(total) online")
    }

    private static func openAgentCounts(_ view: DeviceView) -> [String: Int] {
        var counts: [String: Int] = [:]
        for agent in view.inbox.agents {
            guard agent.chief != true, agent.snoozedUntil == nil, agent.settledAt == nil,
                let projectId = agent.project
            else { continue }
            counts[projectId, default: 0] += 1
        }
        return counts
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
            var shared: SharedOrg?
            var rank: Int
            var chiefCount: Int
            var hasOwner: Bool
            var primaryProject: ProjectInfo
            let firstHostIndex: Int
            let firstProjectIndex: Int
            var pathsByCore: [String: Set<String>]
            var projectIdsByCore: [String: Set<String>]
            var openAgentIds: Set<String>
            var fallbackCount: Int
        }

        var groups: [Group] = []
        var byIdentity: [String: Int] = [:]

        for (hostIndex, device) in devices.enumerated() {
            guard let view = Hub.shared.live(device.core).view else { continue }
            var openIdsByProject: [String: Set<String>] = [:]
            for agent in view.inbox.agents {
                guard agent.chief != true, agent.snoozedUntil == nil, agent.settledAt == nil,
                    let projectId = agent.project
                else { continue }
                openIdsByProject[projectId, default: []].insert(agent.agentId)
            }
            for (projectIndex, project) in view.workspace.projects.enumerated() {
                let identity = project.identity.flatMap { $0.isEmpty ? nil : $0 }
                let rank = standingRank(project)
                let openIds = openIdsByProject[project.id] ?? []
                let isOwner = project.chief != nil && project.chiefHome == nil
                let chiefCount = project.chiefCount ?? 0

                if let identity, let existingIdx = byIdentity[identity] {
                    if rank < groups[existingIdx].rank { groups[existingIdx].rank = rank }
                    if isOwner && (!groups[existingIdx].hasOwner || chiefCount > groups[existingIdx].chiefCount) {
                        groups[existingIdx].name = project.name
                        groups[existingIdx].shared = project.shared ?? groups[existingIdx].shared
                        groups[existingIdx].primaryProject = project
                        groups[existingIdx].chiefCount = chiefCount
                        groups[existingIdx].hasOwner = true
                    } else if groups[existingIdx].shared == nil, let shared = project.shared {
                        groups[existingIdx].shared = shared
                    }
                    groups[existingIdx].pathsByCore[device.core, default: []].insert(project.path)
                    groups[existingIdx].projectIdsByCore[device.core, default: []].insert(project.id)
                    groups[existingIdx].openAgentIds.formUnion(openIds)
                    groups[existingIdx].fallbackCount = max(groups[existingIdx].fallbackCount, project.agents ?? 0)
                } else {
                    let key = identity.map { "id:\($0)" } ?? "\(device.core):\(project.id)"
                    let group = Group(
                        key: key,
                        name: project.name,
                        shared: project.shared,
                        rank: rank,
                        chiefCount: chiefCount,
                        hasOwner: isOwner,
                        primaryProject: project,
                        firstHostIndex: hostIndex,
                        firstProjectIndex: projectIndex,
                        pathsByCore: [device.core: [project.path]],
                        projectIdsByCore: [device.core: [project.id]],
                        openAgentIds: openIds,
                        fallbackCount: project.agents ?? 0
                    )
                    if let identity { byIdentity[identity] = groups.count }
                    groups.append(group)
                }
            }
        }

        groups.sort {
            ($0.rank, $0.firstHostIndex, $0.firstProjectIndex) < ($1.rank, $1.firstHostIndex, $1.firstProjectIndex)
        }
        return groups.map { group in
            SidebarProject(
                key: group.key,
                name: group.name,
                shared: group.shared,
                agentCount: max(0, max(group.openAgentIds.count, group.fallbackCount)),
                pathsByCore: group.pathsByCore,
                projectIdsByCore: group.projectIdsByCore,
                primaryProject: group.primaryProject
            )
        }
    }
}

struct ProjectGlyph: View {
    @Environment(\.palette) private var palette
    let shared: SharedOrg?
    let size: CGFloat

    var body: some View {
        if let shared, !shared.name.isEmpty {
            let hue = Self.orgHue(shared.org)
            let letter = String(shared.name.prefix(1)).uppercased()
            Text(letter)
                .font(Theme.ui(size * 0.54, .semibold))
                .foregroundStyle(Self.hslColor(hue: hue, saturation: 0.6, lightness: 0.68, alpha: 1))
                .frame(width: size, height: size)
                .background(
                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                        .fill(Self.hslColor(hue: hue, saturation: 0.5, lightness: 0.5, alpha: 0.2))
                )
        } else {
            IconView(icon: Icons.folder, size: size)
                .foregroundStyle(palette.live)
        }
    }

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

struct SettingsOrb: View {
    @Environment(\.palette) private var palette
    let size: CGFloat

    var body: some View {
        let highlight = blendColor(palette.accent, .white, fraction: 0.34)
        let mid = blendColor(palette.accent, .black, fraction: 0.14)
        let shadow = blendColor(palette.accent, palette.ground, fraction: 0.62)
        Circle()
            .fill(
                RadialGradient(
                    stops: [
                        .init(color: highlight, location: 0),
                        .init(color: mid, location: 0.45),
                        .init(color: shadow, location: 1),
                    ],
                    center: UnitPoint(x: 0.30, y: 0.28),
                    startRadius: 0,
                    endRadius: size * 0.85
                )
            )
            .frame(width: size, height: size)
            .accessibilityHidden(true)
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
                        ProjectGlyph(shared: project.shared, size: 14)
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
    let onOpenHosts: () -> Void
    let onOpenSettings: () -> Void
    @ViewBuilder var content: Content

    @State private var dragDelta: CGFloat = 0
    @State private var dragging = false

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
            HStack(spacing: 10) {
                IconView(icon: Icons.brand, size: 22)
                    .foregroundStyle(palette.accent)
                Text("Sikemux")
                    .font(Theme.ui(17, .semibold))
                    .tracking(-0.3)
                    .foregroundStyle(palette.ink)
            }
            .padding(.horizontal, 18)
            .padding(.top, 2)
            .padding(.bottom, 6)
            .frame(height: 54, alignment: .leading)

            VStack(spacing: 0) {
                navRow(
                    section: .agents,
                    trailing: {
                        if data.agentsCount > 0 { countText(data.agentsCount) }
                    }
                )
                navRow(
                    section: .asks,
                    trailing: {
                        if data.asksCount > 0 { asksBadge(data.asksCount) }
                    }
                )
                navRow(
                    section: .artifacts,
                    trailing: {
                        if data.artifactsCount > 0 { countText(data.artifactsCount) }
                    }
                )
            }

            HStack(spacing: 10) {
                Text("PROJECTS")
                    .font(Theme.ui(11, .medium))
                    .tracking(1.76)
                    .foregroundStyle(palette.tertiary)
                Hairline(color: palette.border)
            }
            .padding(.horizontal, 18)
            .padding(.top, 20)
            .padding(.bottom, 8)

            ScrollView(showsIndicators: false) {
                VStack(spacing: 0) {
                    allProjectsRow
                    ForEach(data.projects) { project in
                        projectRow(project)
                    }
                }
                .padding(.bottom, 12)
            }
            .frame(maxHeight: .infinity)

            footer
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

    private func navRow<Trailing: View>(
        section item: HomeSection, @ViewBuilder trailing: () -> Trailing
    ) -> some View {
        let active = section == item
        return Button {
            Haptics.select()
            onSelectSection(item)
            settle(shouldOpen: false)
        } label: {
            HStack(spacing: 12) {
                IconView(icon: item.icon, size: 19)
                    .foregroundStyle(active ? palette.ink : palette.tertiary)
                Text(item.title)
                    .font(Theme.ui(15, .medium))
                    .tracking(-0.15)
                    .foregroundStyle(active ? palette.ink : palette.secondary)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                trailing()
            }
            .padding(.horizontal, 10)
            .frame(height: 44)
            .background(
                RoundedRectangle(cornerRadius: 10, style: .continuous).fill(active ? palette.active : .clear)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .padding(.horizontal, 8)
        .accessibilityAddTraits(active ? [.isSelected, .isButton] : .isButton)
    }

    private var allProjectsRow: some View {
        let selected = data.selectedProjectKey == nil
        return Button {
            Haptics.select()
            onSelectProject(nil)
            settle(shouldOpen: false)
        } label: {
            HStack(spacing: 12) {
                IconView(icon: Icons.stack, size: 17)
                    .foregroundStyle(selected ? palette.ink : palette.tertiary)
                Text("All projects")
                    .font(Theme.ui(14.5, .medium))
                    .tracking(-0.15)
                    .foregroundStyle(selected ? palette.ink : palette.secondary)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if selected {
                    IconView(icon: Icons.check, size: 16).foregroundStyle(palette.ink)
                } else if data.agentsCount > 0 {
                    countText(data.agentsCount)
                }
            }
            .padding(.horizontal, 10)
            .frame(height: 40)
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .padding(.horizontal, 8)
        .accessibilityAddTraits(selected ? [.isSelected, .isButton] : .isButton)
    }

    private func projectRow(_ project: SidebarProject) -> some View {
        let selected = data.selectedProjectKey == project.key
        return Button {
            Haptics.select()
            onSelectProject(project.key)
            settle(shouldOpen: false)
        } label: {
            HStack(spacing: 12) {
                ProjectGlyph(shared: project.shared, size: 17)
                Text(project.name)
                    .font(Theme.ui(14.5, .medium))
                    .tracking(-0.15)
                    .foregroundStyle(selected ? palette.ink : palette.secondary)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if selected {
                    IconView(icon: Icons.check, size: 16).foregroundStyle(palette.ink)
                } else if project.agentCount > 0 {
                    countText(project.agentCount)
                }
            }
            .padding(.horizontal, 10)
            .frame(height: 40)
            .contentShape(Rectangle())
        }
        .buttonStyle(RowPressStyle())
        .padding(.horizontal, 8)
        .accessibilityAddTraits(selected ? [.isSelected, .isButton] : .isButton)
    }

    private var footer: some View {
        VStack(spacing: 0) {
            Hairline(color: palette.border)
            Spacer().frame(height: 8)
            Button {
                Haptics.tap()
                settle(shouldOpen: false)
                onOpenHosts()
            } label: {
                HStack(spacing: 12) {
                    IconView(icon: Icons.laptop, size: 19).foregroundStyle(palette.tertiary)
                    Text("Hosts")
                        .font(Theme.ui(15, .medium))
                        .tracking(-0.15)
                        .foregroundStyle(palette.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if !data.hostsSummary.isEmpty {
                        Text(data.hostsSummary)
                            .font(Theme.ui(12.5, .medium))
                            .monospacedDigit()
                            .foregroundStyle(palette.tertiary)
                    }
                }
                .padding(.horizontal, 10)
                .frame(height: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(RowPressStyle())
            .padding(.horizontal, 8)

            Button {
                Haptics.tap()
                settle(shouldOpen: false)
                onOpenSettings()
            } label: {
                HStack(spacing: 12) {
                    SettingsOrb(size: 20)
                    Text("Settings")
                        .font(Theme.ui(15, .medium))
                        .tracking(-0.15)
                        .foregroundStyle(palette.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.horizontal, 10)
                .frame(height: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(RowPressStyle())
            .padding(.horizontal, 8)
        }
        .padding(.bottom, 6)
    }

    private func countText(_ count: Int) -> some View {
        Text("\(count)")
            .font(Theme.ui(12.5, .medium))
            .monospacedDigit()
            .foregroundStyle(palette.tertiary)
    }

    private func asksBadge(_ count: Int) -> some View {
        Text(count > 99 ? "99+" : "\(count)")
            .font(Theme.ui(12, .semibold))
            .monospacedDigit()
            .foregroundStyle(palette.ground)
            .padding(.horizontal, 6)
            .frame(minWidth: 20, minHeight: 20)
            .background(Capsule().fill(palette.warn))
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
