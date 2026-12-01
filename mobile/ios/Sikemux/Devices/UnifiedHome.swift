import SikemuxCore
import SwiftUI

private struct HostData: Identifiable {
    let device: PairedDevice
    let name: String
    let live: HostLive
    let view: DeviceView?
    let online: Bool
    let connecting: Bool
    let stale: Bool
    let statusLine: String

    var id: String { device.core }
    var core: String { device.core }
    var full: Bool { device.access == .full }
}

private struct UnifiedItem {
    let id: String
    let host: HostData
    let lead: String?
    let project: String?
    let projectName: String?
    let snoozed: Bool
    let away: Bool
    let chiefLed: Bool
    let startedAt: Int?
    var agent: AgentShown?
    var worker: RemoteAgent?

    var urgencyRank: Int {
        if let agent { return AgentTree.urgencyRank(agent) }
        if let worker { return AgentTree.urgencyRank(worker) }
        return 3
    }

    var activityAt: Int {
        if let agent { return AgentTree.activityAt(agent) }
        if let worker { return AgentTree.activityAt(worker) }
        return startedAt ?? 0
    }
}

private struct UnifiedTeam: Identifiable {
    let id: String
    let host: HostData?
    let project: ProjectInfo?
    let chief: AgentShown?
    let items: [UnifiedItem]
}

private struct HostRecentItem: Identifiable {
    let host: HostData
    let chat: RecentInfo
    let projectName: String?

    var id: String { "\(host.core):\(chat.id)" }
}

/// Unified cross-device Home ("All" mode when 2+ hosts are paired): draws the desktop tab rail's All Projects tree
/// across every paired host (folded projects ranked by standing, @Chief headers with host badges, collapsible
/// parent-child agent trees, snoozed, and recent), plus Terminals, open Asks, and Artifacts.
struct UnifiedHome: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let devices: [PairedDevice]
    let accountHosts: [WireDevice]
    let unpaired: [WireDevice]

    @State private var tab: Route.DeviceTab = .agents
    @State private var visitedTabs: Set<Route.DeviceTab> = [.agents]
    @State private var showAllRecent = false
    @State private var resuming: String?
    @State private var resumeNote: (text: String, failed: Bool)?
    @State private var snoozing: (core: String, agentId: String)?
    @State private var held: [String]?
    private static let recentShown = 10

    var body: some View {
        let hosts = buildHosts()
        let showHostTags = hosts.count > 1
        let openCallsTotal = hosts.reduce(0) { $0 + ($1.view?.calls ?? []).filter { $0.state == .open }.count }
        let facesByCore = Dictionary(uniqueKeysWithValues: hosts.map { ($0.core, Faces($0.view)) })
        let crewByCore = Dictionary(uniqueKeysWithValues: hosts.map { ($0.core, Crew($0.view)) })

        VStack(spacing: 0) {
            HostTabs(tab: tab, calling: openCallsTotal) { next in
                if next != tab { Haptics.select() }
                visitedTabs.insert(next)
                tab = next
            }

            MinuteClock { now in
                ZStack(alignment: .top) {
                    if visitedTabs.contains(.agents) || (tab != .terminals && tab != .calls && tab != .artifacts) {
                        let isAgents = tab != .terminals && tab != .calls && tab != .artifacts
                        tabScroll(hosts: hosts, isArtifacts: false) {
                            agentsTab(
                                hosts: hosts, now: now, showHostTags: showHostTags,
                                facesByCore: facesByCore, crewByCore: crewByCore)
                        }
                        .opacity(isAgents ? 1 : 0)
                        .allowsHitTesting(isAgents)
                        .accessibilityHidden(!isAgents)
                        .zIndex(isAgents ? 1 : 0)
                    }
                    if visitedTabs.contains(.terminals) || tab == .terminals {
                        let isTerminals = tab == .terminals
                        tabScroll(hosts: hosts, isArtifacts: false) {
                            UnifiedTerminals(hosts: hosts, showHostTags: showHostTags)
                        }
                        .opacity(isTerminals ? 1 : 0)
                        .allowsHitTesting(isTerminals)
                        .accessibilityHidden(!isTerminals)
                        .zIndex(isTerminals ? 1 : 0)
                    }
                    if visitedTabs.contains(.calls) || tab == .calls {
                        let isCalls = tab == .calls
                        tabScroll(hosts: hosts, isArtifacts: false) {
                            UnifiedCalls(
                                hosts: hosts, now: now, showHostTags: showHostTags, facesByCore: facesByCore)
                        }
                        .opacity(isCalls ? 1 : 0)
                        .allowsHitTesting(isCalls)
                        .accessibilityHidden(!isCalls)
                        .zIndex(isCalls ? 1 : 0)
                    }
                    if visitedTabs.contains(.artifacts) || tab == .artifacts {
                        let isArtifacts = tab == .artifacts
                        tabScroll(hosts: hosts, isArtifacts: true) {
                            UnifiedArtifacts(
                                hosts: hosts, now: now, showHostTags: showHostTags, active: isArtifacts)
                        }
                        .opacity(isArtifacts ? 1 : 0)
                        .allowsHitTesting(isArtifacts)
                        .accessibilityHidden(!isArtifacts)
                        .zIndex(isArtifacts ? 1 : 0)
                    }
                }
            }
        }
        .sheet(shown: Binding(get: { snoozing != nil }, set: { if !$0 { snoozing = nil } })) {
            if let target = snoozing,
                let shown = Hub.shared.live(target.core).view?.inbox.agents.first(where: {
                    $0.agentId == target.agentId
                })
            {
                AwaySheet(core: target.core, shown: shown) { snoozing = nil }
            }
        }
    }

    @ViewBuilder
    private func tabScroll<Content: View>(
        hosts: [HostData], isArtifacts: Bool, @ViewBuilder content: () -> Content
    ) -> some View {
        ScrollView(showsIndicators: false) {
            LazyVStack(alignment: .leading, spacing: 0) {
                content()
            }
            .padding(.horizontal, 16)
            .padding(.bottom, bottomGap + 24)
        }
        .refreshable {
            retryAllHosts()
            if isArtifacts {
                for host in hosts where host.live.isOpen {
                    await HostArtifacts.of(host.core).refresh()
                }
            }
            await Hub.shared.reloadDevices()
        }
    }

    private func retryAllHosts() {
        for device in devices { Hub.shared.retry(device.core) }
        for host in unpaired {
            if case .joining = HostJoins.shared.states[host.key] { continue }
            HostJoins.shared.retry(host)
        }
        AccountHosts.shared.retry()
    }

    @ViewBuilder
    private func agentsTab(
        hosts: [HostData], now: Date, showHostTags: Bool,
        facesByCore: [String: Faces?], crewByCore: [String: Crew?]
    ) -> some View {
        let data = collectAgents(hosts: hosts)
        let teams = keptStill(data.teams)
        let folded = Folded.shared.teams
        let away = AgentTree.tree(data.snoozed, id: \.id, lead: \.lead, root: 0, folded: [])
        let shownRecent = showAllRecent ? data.recent : Array(data.recent.prefix(Self.recentShown))
        let hasTeams = teams.contains { $0.project != nil || !$0.items.isEmpty }
        let noHostViews = hosts.allSatisfy { $0.view == nil }
        let anyJoining = unpaired.contains {
            if case .joining = HostJoins.shared.states[$0.key] { return true }
            return false
        }
        let anyConnecting = hosts.contains(where: \.connecting) || anyJoining
        let allOffline = hosts.allSatisfy { !$0.online && !$0.connecting } && !anyJoining

        AwayNoteView()

        if hasTeams {
            Rows {
                ForEach(teams) { team in
                    let (led, own) = byStarter(team)
                    let chiefFoldId = team.project.map { "chief:\($0.id)" }
                    let chiefShut = chiefFoldId.map { !led.isEmpty && folded.contains($0) } == true
                    let ledNeedsYou = led.contains { $0.agent?.group == .blocked }
                    let placed =
                        chiefShut
                        ? [] : AgentTree.tree(led, id: \.id, lead: \.lead, root: 1, folded: folded)
                    if let project = team.project, let host = team.host, let chiefFoldId {
                        ChiefRow(
                            core: host.core, project: project, shown: team.chief, mixed: data.multiProject, now: now,
                            foldId: led.isEmpty ? nil : chiefFoldId, foldCount: led.isEmpty ? nil : led.count,
                            teamNeedsYou: chiefShut && ledNeedsYou,
                            hostTag: showHostTags ? host.name : nil
                        )
                        .modifier(TreeLines(open: !placed.isEmpty))
                        .opacity(host.stale ? 0.55 : 1)
                        .environment(\.faces, facesByCore[host.core] ?? nil)
                        .environment(\.crew, crewByCore[host.core] ?? nil)
                    }
                    ForEach(placed, id: \.item.id) { entry in
                        treeRow(
                            entry, folds: true, teamHostCore: team.host?.core, names: data.names,
                            needingAbove: data.needingAbove, now: now, showHostTags: showHostTags,
                            showProject: false,
                            facesByCore: facesByCore, crewByCore: crewByCore)
                    }
                    let apart = AgentTree.tree(own, id: \.id, lead: \.lead, root: 0, folded: folded)
                    ForEach(apart, id: \.item.id) { entry in
                        treeRow(
                            entry, folds: true, teamHostCore: team.host?.core, names: data.names,
                            needingAbove: data.needingAbove, now: now, showHostTags: showHostTags,
                            showProject: data.multiProject && team.project == nil,
                            facesByCore: facesByCore, crewByCore: crewByCore)
                    }
                }
            }
            .animation(still ? nil : .snappy(duration: 0.28), value: teams.map(\.id))
            .onTouch { touching in
                if !touching {
                    held = nil
                } else if held == nil {
                    held = teams.map(\.id)
                }
            }
            .padding(.top, 10)
        }

        AwayGroup(label: String(localized: "Snoozed"), fold: .snoozed, count: away.count) {
            ForEach(away, id: \.item.id) { entry in
                treeRow(
                    entry, folds: false, teamHostCore: nil, names: data.names,
                    needingAbove: [], now: now, showHostTags: showHostTags,
                    showProject: false,
                    facesByCore: facesByCore, crewByCore: crewByCore)
            }
        }

        if !data.recent.isEmpty {
            SectionLabel("Recent")
            Rows {
                ForEach(shownRecent) { item in
                    Row(
                        title: item.chat.title, place: item.projectName,
                        onPress: { resumeRecent(host: item.host, chat: item.chat) },
                        mark: { AgentMark(provider: item.chat.provider, size: 20) },
                        end: {
                            HStack(spacing: 6) {
                                if showHostTags { HostTag(name: item.host.name) }
                                if resuming == item.id {
                                    Working()
                                } else {
                                    Text(Format.age(Format.date(millis: item.chat.activeAt), now: now))
                                        .font(Theme.ui(12))
                                        .monospacedDigit()
                                        .foregroundStyle(palette.tertiary)
                                }
                            }
                        }
                    )
                    .opacity(item.host.stale ? 0.55 : 1)
                }
                if shownRecent.count < data.recent.count {
                    Button {
                        showAllRecent = true
                    } label: {
                        Text("Show \(data.recent.count - shownRecent.count) more")
                            .metaStyle(palette)
                            .padding(.leading, 38)
                            .padding(.trailing, 8)
                            .frame(maxWidth: .infinity, minHeight: 40, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(RowPressStyle())
                }
            }
            if let resumeNote {
                Text(resumeNote.text)
                    .font(Theme.ui(12.5))
                    .foregroundStyle(resumeNote.failed ? palette.danger : palette.tertiary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 8)
                    .padding(.top, 8)
            }
        }

        if !hasTeams && away.isEmpty && data.recent.isEmpty {
            if noHostViews && allOffline {
                Prompt(
                    icon: Icons.laptop,
                    title: String(localized: "Can't reach your hosts"),
                    detail: String(localized: "They may be asleep, offline, or have remote access turned off."),
                    fill: false
                ) {
                    ActionButton("Try again") {
                        Haptics.tap()
                        retryAllHosts()
                        Task { await Hub.shared.reloadDevices() }
                    }
                    .padding(.top, 20)
                }
                .padding(.top, 60)
            } else if noHostViews && anyConnecting {
                HStack(spacing: 10) {
                    Working()
                    Text("Reaching your hosts…").metaStyle(palette)
                }
                .frame(maxWidth: .infinity)
                .padding(.top, 120)
            } else {
                EmptyState(icon: Icons.agentLine, text: String(localized: "No agents running."))
            }
        }
    }

    @ViewBuilder
    private func treeRow(
        _ placed: AgentTree.Placed<UnifiedItem>, folds: Bool, teamHostCore: String?,
        names: [String: String], needingAbove: Set<String>, now: Date, showHostTags: Bool,
        showProject: Bool,
        facesByCore: [String: Faces?], crewByCore: [String: Crew?]
    ) -> some View {
        let item = placed.item
        let lead = placed.leadApart.flatMap { names[$0] }
        let fold = folds && placed.below > 0 ? placed.below : nil
        let shutNeedsYou = fold != nil && Folded.shared.teams.contains(item.id) && needingAbove.contains(item.id)
        let rowHostTag: String? =
            showHostTags && (teamHostCore == nil || item.host.core != teamHostCore) ? item.host.name : nil
        let projectTag: String? = showProject && placed.depth == 0 ? item.projectName : nil
        let onHold: (() -> Void)? = item.host.full ? { snoozing = (item.host.core, item.id) } : nil

        Group {
            if let worker = item.worker {
                WorkerRow(worker: worker, now: now, lead: lead, projectTag: projectTag, fold: fold)
            } else if let agent = item.agent {
                if agent.session == nil {
                    ChatRow(
                        core: item.host.core, shown: agent, now: now, onHold: onHold, lead: lead,
                        projectTag: projectTag, hostTag: rowHostTag, fold: fold, teamNeedsYou: shutNeedsYou)
                } else {
                    TerminalAgentRow(
                        shown: agent, now: now,
                        onOpen: {
                            visitedTabs.insert(.terminals)
                            tab = .terminals
                        },
                        onHold: onHold, lead: lead, projectTag: projectTag,
                        hostTag: rowHostTag, fold: fold, teamNeedsYou: shutNeedsYou)
                }
            }
        }
        .modifier(TreeLines(depth: placed.depth, lines: placed.lines, open: placed.open))
        .opacity(item.host.stale ? 0.55 : 1)
        .environment(\.faces, facesByCore[item.host.core] ?? nil)
        .environment(\.crew, crewByCore[item.host.core] ?? nil)
    }

    private func buildHosts() -> [HostData] {
        devices.map { device in
            let live = Hub.shared.live(device.core)
            let status = HostStatus(live, device: device)
            let showOnline = status.online || (status.stale && live.quietReconnect)
            let connecting = !showOnline && status.connecting && status.problem == nil
            let onAccount = accountHosts.first { $0.key == device.core }
            let name = onAccount.map(\.name).flatMap { $0.isEmpty ? nil : $0 } ?? device.displayName
            return HostData(
                device: device, name: name, live: live, view: live.view, online: showOnline,
                connecting: connecting, stale: !showOnline && live.view != nil, statusLine: status.line)
        }
    }

    private func rank(_ project: ProjectInfo) -> Int {
        switch project.standing {
        case .needsYou: 0
        case .atWork: 1
        default: 2
        }
    }

    private func leadsOf(_ items: [UnifiedItem]) -> [String: String] {
        Dictionary(
            items.compactMap { item in item.lead.map { (item.id, $0) } }, uniquingKeysWith: { first, _ in first })
    }

    private func byStarter(_ team: UnifiedTeam) -> (led: [UnifiedItem], own: [UnifiedItem]) {
        let items = team.items
        guard team.project != nil else { return ([], items) }
        let lead = leadsOf(items)
        let ids = Set(items.map(\.id))
        let led = Set(items.filter(\.chiefLed).map(\.id))
        let byChief = { (item: UnifiedItem) in led.contains(AgentTree.top(of: item.id, lead, among: ids)) }
        return (items.filter(byChief), items.filter { !byChief($0) })
    }

    private func keptStill(_ teams: [UnifiedTeam]) -> [UnifiedTeam] {
        guard let held else { return teams }
        let at = Dictionary(held.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        return teams.enumerated()
            .sorted { (at[$0.element.id] ?? held.count + $0.offset) < (at[$1.element.id] ?? held.count + $1.offset) }
            .map(\.element)
    }

    private func collectAgents(hosts: [HostData]) -> (
        teams: [UnifiedTeam], snoozed: [UnifiedItem], names: [String: String],
        needingAbove: Set<String>, recent: [HostRecentItem], multiProject: Bool
    ) {
        struct Copy {
            let host: HostData
            let hostIndex: Int
            let project: ProjectInfo
            let projectIndex: Int
        }
        struct FoldedGroup {
            let key: String
            var copies: [Copy]
            var rank: Int
            let firstHostIndex: Int
            let firstProjectIndex: Int
        }

        var chiefs = Set<String>()
        var names: [String: String] = [:]
        var openProjectsByHost: [String: Set<String>] = [:]
        var recent: [HostRecentItem] = []
        var projectNames: [String: String] = [:]

        for host in hosts {
            guard let view = host.view else { continue }
            var openProjects = Set<String>()
            for agent in view.inbox.agents {
                if let name = agent.name { names[agent.agentId] = name }
                if agent.chief == true { chiefs.insert(agent.agentId) }
                if let project = agent.project, agent.snoozedUntil == nil, agent.settledAt == nil {
                    openProjects.insert(project)
                }
            }
            for worker in view.inbox.remoteAgents {
                if let name = worker.name, names[worker.agentId] == nil { names[worker.agentId] = name }
            }
            openProjectsByHost[host.core] = openProjects

            let projectById = Dictionary(
                view.workspace.projects.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
            for (projectId, projectName) in projectById {
                projectNames["\(host.core):\(projectId)"] = projectName
            }
            for chat in view.recent where chat.agentId == nil {
                recent.append(HostRecentItem(host: host, chat: chat, projectName: projectById[chat.project]))
            }
        }

        var foldedGroups: [FoldedGroup] = []
        var byIdentity: [String: Int] = [:]
        var copyToGroupKey: [String: String] = [:]

        for (hostIndex, host) in hosts.enumerated() {
            guard let view = host.view else { continue }
            let openProjects = openProjectsByHost[host.core] ?? []
            for (projectIndex, project) in view.workspace.projects.enumerated() {
                let shown =
                    project.chief != nil || project.chiefHome != nil || (project.agents ?? 0) > 0
                    || openProjects.contains(project.id)
                guard shown else { continue }

                let copy = Copy(host: host, hostIndex: hostIndex, project: project, projectIndex: projectIndex)
                let projectRank = rank(project)
                if let identity = project.identity, !identity.isEmpty, let existingIndex = byIdentity[identity] {
                    foldedGroups[existingIndex].copies.append(copy)
                    if projectRank < foldedGroups[existingIndex].rank {
                        foldedGroups[existingIndex].rank = projectRank
                    }
                    copyToGroupKey["\(host.core):\(project.id)"] = foldedGroups[existingIndex].key
                } else {
                    let key =
                        project.identity.flatMap { $0.isEmpty ? nil : "id:\($0)" } ?? "\(host.core):\(project.id)"
                    let group = FoldedGroup(
                        key: key, copies: [copy], rank: projectRank,
                        firstHostIndex: hostIndex, firstProjectIndex: projectIndex)
                    if let identity = project.identity, !identity.isEmpty {
                        byIdentity[identity] = foldedGroups.count
                    }
                    foldedGroups.append(group)
                    copyToGroupKey["\(host.core):\(project.id)"] = key
                }
            }
        }

        foldedGroups.sort {
            ($0.rank, $0.firstHostIndex, $0.firstProjectIndex) < ($1.rank, $1.firstHostIndex, $1.firstProjectIndex)
        }

        func pickPrimary(_ group: FoldedGroup) -> Copy {
            let owners = group.copies.filter { $0.project.chief != nil && $0.project.chiefHome == nil }
            if let best = owners.max(by: { ($0.project.chiefCount ?? 0) < ($1.project.chiefCount ?? 0) }) {
                return best
            }
            for copy in group.copies {
                if let homeHost = copy.project.chiefHome?.host,
                    let target = group.copies.first(where: { $0.host.core == homeHost })
                {
                    return target
                }
            }
            return group.copies[0]
        }

        for group in foldedGroups {
            projectNames[group.key] = pickPrimary(group).project.name
        }

        var remoteLeadByAgent: [String: (lead: String?, projectKey: String?)] = [:]
        for host in hosts {
            guard let view = host.view else { continue }
            for worker in view.inbox.remoteAgents where remoteLeadByAgent[worker.agentId] == nil {
                remoteLeadByAgent[worker.agentId] = (
                    lead: worker.lead,
                    projectKey: worker.project.flatMap { copyToGroupKey["\(host.core):\($0)"] }
                )
            }
        }

        var allItems: [UnifiedItem] = []
        var seen = Set<String>()

        for host in hosts {
            guard let view = host.view else { continue }
            for shown in view.inbox.agents where shown.chief != true && !seen.contains(shown.agentId) {
                seen.insert(shown.agentId)
                let rawLead = shown.lead ?? remoteLeadByAgent[shown.agentId]?.lead
                let isChiefLed = rawLead.map { chiefs.contains($0) } == true
                let lead = rawLead.flatMap { chiefs.contains($0) ? nil : $0 }
                let groupKey =
                    shown.project.flatMap { copyToGroupKey["\(host.core):\($0)"] }
                    ?? remoteLeadByAgent[shown.agentId]?.projectKey
                let resolvedName =
                    groupKey.flatMap { projectNames[$0] }
                    ?? shown.project.flatMap { projectNames["\(host.core):\($0)"] }
                    ?? shown.projectName
                allItems.append(
                    UnifiedItem(
                        id: shown.agentId, host: host, lead: lead, project: groupKey, projectName: resolvedName,
                        snoozed: shown.snoozedUntil != nil,
                        away: shown.snoozedUntil != nil || shown.settledAt != nil,
                        chiefLed: isChiefLed, startedAt: shown.startedAt, agent: shown))
            }
        }

        for host in hosts {
            guard let view = host.view else { continue }
            for worker in view.inbox.remoteAgents where !seen.contains(worker.agentId) {
                seen.insert(worker.agentId)
                let rawLead = worker.lead
                let isChiefLed = rawLead.map { chiefs.contains($0) } == true
                let lead = rawLead.flatMap { chiefs.contains($0) ? nil : $0 }
                let groupKey = worker.project.flatMap { copyToGroupKey["\(host.core):\($0)"] }
                let resolvedName =
                    groupKey.flatMap { projectNames[$0] }
                    ?? worker.project.flatMap { projectNames["\(host.core):\($0)"] }
                    ?? worker.projectName
                allItems.append(
                    UnifiedItem(
                        id: worker.agentId, host: host, lead: lead, project: groupKey, projectName: resolvedName,
                        snoozed: worker.snoozedUntil != nil,
                        away: worker.snoozedUntil != nil || worker.settledAt != nil,
                        chiefLed: isChiefLed, startedAt: worker.startedAt, worker: worker))
            }
        }

        let leading = AgentTree.above(leadsOf(allItems), from: allItems.filter { !$0.away }.map(\.id))
        let main = allItems.filter { !$0.away || leading.contains($0.id) }
        let snoozed = allItems.filter { $0.snoozed && !leading.contains($0.id) }
        let needingAbove = AgentTree.above(leadsOf(main), from: main.filter { $0.agent?.group == .blocked }.map(\.id))

        let mainLead = leadsOf(main)
        let mainIds = Set(main.map(\.id))
        let itemById = Dictionary(main.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let placedGroups = Set(foldedGroups.map(\.key))

        var chiefLedByGroup: [String: [UnifiedItem]] = [:]
        var ownItems: [UnifiedItem] = []

        for item in main {
            let topId = AgentTree.top(of: item.id, mainLead, among: mainIds)
            let top = itemById[topId]
            if top?.chiefLed == true, let groupKey = top?.project, placedGroups.contains(groupKey) {
                chiefLedByGroup[groupKey, default: []].append(item)
            } else {
                ownItems.append(item)
            }
        }

        struct RankedEntry {
            let urgency: Int
            let activity: Int
            let emptyChief: Bool
            let seq: Int
            let team: UnifiedTeam
        }

        var rankedEntries: [RankedEntry] = []
        var seq = 0
        for group in foldedGroups {
            let primary = pickPrimary(group)
            let chief = primary.host.view?.inbox.agents.first {
                $0.chief == true && $0.project == primary.project.id
            }
            let sortedLed = AgentTree.sortTree(
                chiefLedByGroup[group.key] ?? [],
                id: \.id, lead: \.lead, urgency: \.urgencyRank, activity: \.activityAt)
            var urgency = chief.map(AgentTree.urgencyRank) ?? 3
            var activity = chief.map(AgentTree.activityAt) ?? 0
            for item in sortedLed {
                urgency = min(urgency, item.urgencyRank)
                activity = max(activity, item.activityAt)
            }
            let team = UnifiedTeam(
                id: group.key, host: primary.host, project: primary.project, chief: chief, items: sortedLed)
            rankedEntries.append(
                RankedEntry(
                    urgency: urgency, activity: activity, emptyChief: chief == nil && sortedLed.isEmpty,
                    seq: seq, team: team))
            seq += 1
        }

        let ownSubtrees = AgentTree.splitRankedSubtrees(
            ownItems, id: \.id, lead: \.lead, urgency: \.urgencyRank, activity: \.activityAt)
        for subtree in ownSubtrees {
            guard let root = subtree.items.first else { continue }
            let team = UnifiedTeam(
                id: "own:\(root.host.core):\(subtree.rootId)",
                host: nil, project: nil, chief: nil, items: subtree.items)
            rankedEntries.append(
                RankedEntry(
                    urgency: subtree.rollup.urgency, activity: subtree.rollup.activity, emptyChief: false,
                    seq: seq, team: team))
            seq += 1
        }

        rankedEntries.sort { lhs, rhs in
            if lhs.urgency != rhs.urgency { return lhs.urgency < rhs.urgency }
            if lhs.activity != rhs.activity { return lhs.activity > rhs.activity }
            if lhs.emptyChief != rhs.emptyChief { return !lhs.emptyChief && rhs.emptyChief }
            return lhs.seq < rhs.seq
        }
        let teams = rankedEntries.map(\.team)

        var distinctProjects = Set(foldedGroups.map(\.key))
        for item in main {
            if let key = item.project ?? item.projectName, !key.isEmpty {
                distinctProjects.insert(key)
            }
        }

        recent.sort { $0.chat.activeAt > $1.chat.activeAt }
        return (teams, snoozed, names, needingAbove, recent, distinctProjects.count > 1)
    }

    private func resumeRecent(host: HostData, chat: RecentInfo) {
        let key = "\(host.core):\(chat.id)"
        guard resuming == nil else { return }
        guard host.full else {
            Haptics.warning()
            resumeNote = (String(localized: "This phone can only watch \(host.name)."), false)
            return
        }
        guard host.live.isOpen, let connection = host.live.connection else {
            Haptics.failure()
            resumeNote = (String(localized: "Not connected to \(host.name)."), true)
            return
        }
        Haptics.tap()
        resumeNote = nil
        resuming = key
        Task {
            defer { resuming = nil }
            do {
                let agentId = try await connection.resumeChat(recent: chat.id)
                Router.shared.push(.chat(core: host.core, agent: agentId))
            } catch {
                Haptics.failure()
                resumeNote = (problem(error), true)
            }
        }
    }
}

private struct UnifiedTerminals: View {
    @Environment(\.palette) private var palette
    let hosts: [HostData]
    let showHostTags: Bool

    private struct TerminalEntry: Identifiable {
        let host: HostData
        let session: SessionInfo
        var id: String { "\(host.core):\(session.id)" }
    }

    var body: some View {
        var order: [String] = []
        var groups: [String: [TerminalEntry]] = [:]
        for host in hosts {
            guard let view = host.view else { continue }
            for session in view.sessions {
                let project = view.project(id: session.project)?.name ?? String(localized: "Other")
                if groups[project] == nil { order.append(project) }
                groups[project, default: []].append(TerminalEntry(host: host, session: session))
            }
        }

        return VStack(spacing: 0) {
            if order.isEmpty {
                EmptyState(icon: Icons.terminal, text: String(localized: "No terminals open."))
            }
            ForEach(order, id: \.self) { project in
                let items = groups[project] ?? []
                let uniqueCores = Set(items.map(\.host.core))
                let singleHost = uniqueCores.count == 1 ? items.first?.host : nil
                SectionLabel(text: project) {
                    if showHostTags, let singleHost {
                        HostTag(name: singleHost.name)
                    }
                }
                Rows {
                    ForEach(items) { entry in
                        terminalRow(
                            host: entry.host, session: entry.session, showRowHost: showHostTags && singleHost == nil)
                    }
                }
            }
        }
    }

    private func terminalRow(host: HostData, session: SessionInfo, showRowHost: Bool) -> some View {
        let title: String = {
            if let task = session.task { return task.label }
            if session.agentName != nil {
                return session.title ?? Catalog.label(session.agentType ?? "agent", core: host.core)
            }
            return session.agentType ?? String(localized: "Terminal")
        }()
        let detail: String = {
            if let task = session.task { return task.command }
            if session.running { return String(localized: "Running") }
            if let signal = session.exit?.signal { return String(localized: "stopped by \(signal)") }
            return session.exit?.code.map { String(localized: "exited \($0)") } ?? String(localized: "exited")
        }()
        return Row(
            title: title, name: session.task == nil ? session.agentName : nil,
            detailText: Text(detail).font(Theme.mono(12)), dim: !session.running,
            mark: {
                IconView(icon: Icons.terminal, size: 15)
                    .foregroundStyle(session.running ? palette.live : palette.tertiary)
            },
            end: {
                HStack(spacing: 6) {
                    if showRowHost { HostTag(name: host.name) }
                    if session.running {
                        if session.task != nil {
                            Working()
                        } else {
                            Circle().fill(palette.live).frame(width: 7, height: 7)
                        }
                    }
                }
            }
        )
        .opacity(host.stale ? 0.55 : 1)
    }
}

private struct UnifiedCalls: View {
    @Environment(\.palette) private var palette
    let hosts: [HostData]
    let now: Date
    let showHostTags: Bool
    let facesByCore: [String: Faces?]

    private struct CallEntry: Identifiable {
        let host: HostData
        let call: PersonCall
        var id: String { "\(host.core):\(call.id)" }
    }

    var body: some View {
        let open: [CallEntry] = hosts.flatMap { host in
            HostCalls.of(host.core).open(in: nil).map { CallEntry(host: host, call: $0) }
        }
        .sorted { $0.call.raisedAt > $1.call.raisedAt }

        VStack(alignment: .leading, spacing: 0) {
            if open.isEmpty {
                EmptyState(icon: Icons.message, text: CallWords.noCalls)
            } else {
                Rows {
                    ForEach(open) { entry in
                        Row(
                            title: CallWords.headline(entry.call), place: projectName(entry),
                            onPress: { Router.shared.push(.call(core: entry.host.core, call: entry.call.id)) },
                            mark: {
                                AskerMark(
                                    agentId: entry.call.asker.agentId, provider: entry.call.asker.cli,
                                    chief: entry.call.asker.chief == true, asking: true)
                            },
                            end: {
                                HStack(spacing: 6) {
                                    if showHostTags { HostTag(name: entry.host.name) }
                                    Text(Format.age(Format.date(millis: entry.call.raisedAt), now: now))
                                        .monospacedDigit()
                                        .foregroundStyle(palette.warn)
                                }
                                .font(Theme.ui(12.5))
                                .fixedSize()
                            }
                        )
                        .opacity(entry.host.stale ? 0.55 : 1)
                        .environment(\.faces, facesByCore[entry.host.core] ?? nil)
                    }
                }
                .padding(.top, 10)
            }
        }
    }

    private func projectName(_ entry: CallEntry) -> String {
        entry.host.view?.workspace.projects.first { $0.path == entry.call.project }?.name
            ?? folderName(entry.call.project)
    }
}

private struct UnifiedArtifacts: View {
    @Environment(\.palette) private var palette
    let hosts: [HostData]
    let now: Date
    let showHostTags: Bool
    let active: Bool
    @State private var query = ""
    @FocusState private var searching: Bool

    private struct Entry: Identifiable {
        let host: HostData
        let item: ArtifactItem
        var id: String { "\(host.core):\(item.id)" }
    }

    var body: some View {
        let words = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let terms = words.lowercased().split(whereSeparator: \.isWhitespace).map(String.init)
        let all: [Entry] = hosts.flatMap { host in
            HostArtifacts.of(host.core).items.compactMap { item in
                if !terms.isEmpty {
                    let haystack = "\(item.title) \(item.agent ?? "") \(host.name)".lowercased()
                    guard terms.allSatisfy({ haystack.contains($0) }) else { return nil }
                }
                return Entry(host: host, item: item)
            }
        }
        .sorted { $0.item.shownAt > $1.item.shownAt }
        let shared = all.filter { $0.item.shared != nil }
        let expiring = all.filter { $0.item.shared == nil && !$0.item.life.isKept }
        let kept = all.filter { $0.item.shared == nil && $0.item.life.isKept }
        let loading = hosts.contains { $0.live.isOpen && HostArtifacts.of($0.core).loading } && all.isEmpty
        let openKey = hosts.filter(\.live.isOpen).map(\.core).joined(separator: ",")

        VStack(alignment: .leading, spacing: 0) {
            searchBar
                .padding(.top, 10)
                .padding(.bottom, 8)

            if loading {
                HStack(spacing: 10) {
                    Working()
                    Text(ArtifactWords.loadingArtifacts)
                        .font(Theme.ui(13.5))
                        .foregroundStyle(palette.tertiary)
                }
                .frame(maxWidth: .infinity)
                .padding(.top, 48)
            } else if all.isEmpty {
                let empty =
                    words.isEmpty ? String(localized: "No artifacts yet.") : String(localized: "No artifacts match.")
                EmptyState(icon: words.isEmpty ? Icons.presentation : Icons.search, text: empty)
            } else {
                if !shared.isEmpty {
                    SectionLabel("Shared", count: shared.count)
                    Rows { ForEach(shared) { artifactRow($0) } }
                }
                if !expiring.isEmpty {
                    SectionLabel("Expiring", count: expiring.count)
                    Rows { ForEach(expiring) { artifactRow($0) } }
                }
                if !kept.isEmpty {
                    SectionLabel("Kept", count: kept.count)
                    Rows { ForEach(kept) { artifactRow($0) } }
                }
            }
        }
        .task(id: "\(openKey)|\(words)|\(active)") {
            guard active else { return }
            if !words.isEmpty { try? await Task.sleep(for: .milliseconds(180)) }
            guard !Task.isCancelled else { return }
            await withTaskGroup(of: Void.self) { group in
                for host in hosts where host.live.isOpen {
                    let core = host.core
                    let store = HostArtifacts.of(core)
                    group.addTask { await store.load(project: nil, words: words, silent: store.hasLoaded) }
                }
            }
        }
    }

    private var searchBar: some View {
        HStack(spacing: 8) {
            IconView(icon: Icons.search, size: 15).foregroundStyle(palette.tertiary)
            TextField(
                "", text: $query, prompt: Text("Search artifacts…").foregroundStyle(palette.tertiary)
            )
            .font(Theme.ui(15))
            .foregroundStyle(palette.ink)
            .tint(palette.accent)
            .autocorrectionDisabled()
            .textInputAutocapitalization(.never)
            .submitLabel(.search)
            .focused($searching)
            if !query.isEmpty {
                Button {
                    Haptics.tap()
                    query = ""
                } label: {
                    IconView(icon: Icons.close, size: 14)
                        .foregroundStyle(palette.tertiary)
                        .frame(width: 28, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear search")
            }
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(palette.sunken))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(
                searching ? palette.borderSelected : palette.border, lineWidth: 1))
    }

    private func artifactRow(_ entry: Entry) -> some View {
        let item = entry.item
        let project = item.project.flatMap { entry.host.view?.projectName($0) }
        return Row(
            title: item.title,
            detail: Format.age(Format.date(millis: item.shownAt), now: now),
            place: project,
            onPress: {
                Haptics.tap()
                Router.shared.push(.artifact(core: entry.host.core, id: item.id, title: item.title))
            },
            mark: {
                IconView(icon: Icons.presentation, size: 15)
                    .foregroundStyle(item.shared != nil ? palette.accent : palette.secondary)
            },
            end: {
                HStack(spacing: 6) {
                    if showHostTags { HostTag(name: entry.host.name) }
                    if item.shared != nil || item.life.isKept {
                        IconView(icon: ArtifactIcons.pinFilled, size: 13).foregroundStyle(palette.accent)
                    } else if case .goes(let at) = item.life {
                        Text(ArtifactWords.shortLeft(until: at, now: now))
                            .font(Theme.ui(12))
                            .monospacedDigit()
                            .foregroundStyle(palette.tertiary)
                    }
                }
                .fixedSize()
            })
    }
}
