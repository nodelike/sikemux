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
}

private enum NeedItem: Identifiable {
    case call(host: HostData, call: PersonCall)
    case agent(host: HostData, agent: AgentShown)

    var id: String {
        switch self {
        case .call(let host, let call): "call:\(host.device.core):\(call.id)"
        case .agent(let host, let agent): "need:\(host.device.core):\(agent.agentId)"
        }
    }

    var raisedAt: Int {
        if case .call(_, let call) = self { return call.raisedAt }
        return 0
    }
}

private struct HostAgentItem: Identifiable {
    let host: HostData
    let agent: AgentShown
    let projectName: String?

    var id: String { "\(host.device.core):\(agent.agentId)" }
}

private struct HostProjectItem: Identifiable {
    let host: HostData
    let project: ProjectInfo
    let rank: Int

    var id: String { "\(host.device.core):\(project.id)" }
}

private struct HostRecentItem: Identifiable {
    let host: HostData
    let chat: RecentInfo
    let projectName: String?

    var id: String { "\(host.device.core):\(chat.id)" }
}

/// Unified cross-device Home ("All" mode when 2+ hosts are paired): surfaces needs-you asks, active/working agents,
/// open chats, projects, recent chats, terminals, calls, and artifacts across every paired host with subtle host tags.
/// Cached KeptView snapshots render immediately on cold open without blocking behind a connecting wall.
struct UnifiedHome: View {
    @Environment(\.palette) private var palette
    let devices: [PairedDevice]
    let accountHosts: [WireDevice]
    let unpaired: [WireDevice]
    let onSelectHost: (String) -> Void

    @State private var tab: Route.DeviceTab = .agents
    @State private var showAllRecent = false
    @State private var resuming: String?
    @State private var resumeNote: (text: String, failed: Bool)?
    @State private var snoozing: (core: String, agentId: String)?
    private static let recentShown = 10

    var body: some View {
        let hosts = buildHosts()
        let openCallsTotal = hosts.reduce(0) { $0 + ($1.view?.calls ?? []).filter { $0.state == .open }.count }

        VStack(spacing: 0) {
            HostTabs(tab: tab, calling: openCallsTotal) { next in
                if next != tab { Haptics.select() }
                tab = next
            }

            MinuteClock { now in
                ScrollView(showsIndicators: false) {
                    VStack(alignment: .leading, spacing: 0) {
                        switch tab {
                        case .terminals:
                            UnifiedTerminals(hosts: hosts)
                        case .calls:
                            UnifiedCalls(hosts: hosts, now: now)
                        case .artifacts:
                            UnifiedArtifacts(hosts: hosts, now: now)
                        default:
                            agentsTab(hosts: hosts, now: now)
                        }
                    }
                    .padding(.horizontal, 16)
                    .padding(.bottom, bottomGap + 24)
                }
                .refreshable {
                    for device in devices { Hub.shared.retry(device.core) }
                    AccountHosts.shared.retry()
                    if tab == .artifacts {
                        for host in hosts where host.live.isOpen {
                            await HostArtifacts.of(host.device.core).refresh()
                        }
                    }
                    await Hub.shared.reloadDevices()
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
    private func agentsTab(hosts: [HostData], now: Date) -> some View {
        let data = collectAgents(hosts: hosts)
        let shownRecent = showAllRecent ? data.recent : Array(data.recent.prefix(Self.recentShown))

        if !unpaired.isEmpty {
            VStack(spacing: 10) {
                ForEach(unpaired, id: \.key) { AccountHostCard(host: $0) }
            }
            .padding(.top, 6)
        }
        AwayNoteView()

        if !data.needs.isEmpty {
            SectionLabel("Needs you", count: data.needs.count)
            Rows {
                ForEach(data.needs) { item in
                    switch item {
                    case .call(let host, let call):
                        Row(
                            title: CallWords.headline(call),
                            place: callProjectName(host: host, call: call),
                            onPress: { Router.shared.push(.call(core: host.device.core, call: call.id)) },
                            mark: {
                                AskerMark(
                                    agentId: call.asker.agentId, provider: call.asker.cli,
                                    chief: call.asker.chief == true, asking: true)
                            },
                            end: {
                                HStack(spacing: 6) {
                                    HostTag(name: host.name)
                                    Text(Format.age(Format.date(millis: call.raisedAt), now: now))
                                        .font(Theme.ui(12))
                                        .monospacedDigit()
                                        .foregroundStyle(palette.warn)
                                    NeedsYou()
                                }
                            }
                        )
                        .opacity(host.stale ? 0.55 : 1)
                        .environment(\.faces, Faces(host.view))
                        .environment(\.crew, Crew(host.view))
                    case .agent(let host, let agent):
                        let projectName = agent.project.flatMap { host.view?.project(id: $0)?.name }
                        Row(
                            title: agent.title, name: agent.name, place: projectName,
                            onPress: { Router.shared.push(.chat(core: host.device.core, agent: agent.agentId)) },
                            mark: {
                                AskerMark(
                                    agentId: agent.agentId, provider: agent.cli, chief: agent.chief == true,
                                    turn: agent.turn)
                            },
                            end: {
                                HStack(spacing: 6) {
                                    HostTag(name: host.name)
                                    NeedsYou()
                                }
                            }
                        )
                        .opacity(host.stale ? 0.55 : 1)
                        .environment(\.faces, Faces(host.view))
                        .environment(\.crew, Crew(host.view))
                    }
                }
            }
        }

        if !data.working.isEmpty {
            SectionLabel("Working", count: data.working.count)
            Rows {
                ForEach(data.working) { item in
                    agentRow(item: item, now: now)
                }
            }
        }

        if !data.agents.isEmpty {
            SectionLabel("Agents", count: data.agents.count)
            Rows {
                ForEach(data.agents) { item in
                    agentRow(item: item, now: now)
                }
            }
        }

        if !data.projects.isEmpty {
            SectionLabel("Projects", count: data.projects.count)
            Rows {
                ForEach(data.projects) { item in
                    Row(
                        title: item.project.name, folder: true,
                        onPress: { openProject(host: item.host, project: item.project) },
                        mark: { EmptyView() },
                        end: {
                            HStack(spacing: 6) {
                                HostTag(name: item.host.name)
                                if let view = item.host.view {
                                    ProjectTail(view: view, project: item.project)
                                }
                            }
                        }
                    )
                    .opacity(item.host.stale ? 0.55 : 1)
                    .environment(\.faces, Faces(item.host.view))
                }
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
                                HostTag(name: item.host.name)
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

        ForEach(data.uncached) { host in
            Button {
                Haptics.tap()
                if !host.connecting { Hub.shared.retry(host.device.core) }
            } label: {
                HStack(spacing: 9) {
                    if host.connecting {
                        Working()
                    } else {
                        Dot(color: palette.rest, size: 7, hollow: true)
                    }
                    Text(
                        host.connecting
                            ? String(localized: "Reaching \(host.name)…")
                            : "\(host.name) · \(host.statusLine)"
                    )
                    .metaStyle(palette)
                    .lineLimit(1)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 12)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }

        if data.needs.isEmpty && data.working.isEmpty && data.agents.isEmpty && data.recent.isEmpty
            && data.uncached.isEmpty
        {
            EmptyState(icon: Icons.agentLine, text: String(localized: "No agents running."))
        }
    }

    private func agentRow(item: HostAgentItem, now: Date) -> some View {
        let host = item.host
        let agent = item.agent
        let canHold = host.device.access == .full
        let onPress: () -> Void =
            agent.session != nil
            ? {
                Haptics.select()
                onSelectHost(host.device.core)
            }
            : { Router.shared.push(.chat(core: host.device.core, agent: agent.agentId)) }

        return Row(
            title: agent.title, name: agent.name, place: item.projectName,
            onPress: onPress,
            onLongPress: canHold ? { snoozing = (host.device.core, agent.agentId) } : nil,
            mark: {
                AskerMark(
                    agentId: agent.agentId, provider: agent.cli, chief: agent.chief == true, turn: agent.turn)
            },
            end: {
                HStack(spacing: 6) {
                    HostTag(name: host.name)
                    if agent.subagents > 0 { SubagentCount(count: agent.subagents) }
                    if agent.tasks > 0 { ShellCount(count: agent.tasks) }
                    if let line = agent.line { LinePlace(line: line) }
                    TurnMark(turn: agent.turn, now: now)
                }
            }
        )
        .opacity(host.stale ? 0.55 : 1)
        .environment(\.faces, Faces(host.view))
        .environment(\.crew, Crew(host.view))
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

    private func collectAgents(hosts: [HostData]) -> (
        needs: [NeedItem], working: [HostAgentItem], agents: [HostAgentItem],
        projects: [HostProjectItem], recent: [HostRecentItem], uncached: [HostData]
    ) {
        var needs: [NeedItem] = []
        var working: [HostAgentItem] = []
        var agents: [HostAgentItem] = []
        var projects: [HostProjectItem] = []
        var recent: [HostRecentItem] = []
        var uncached: [HostData] = []

        for host in hosts {
            guard let view = host.view else {
                uncached.append(host)
                continue
            }
            let projectById = Dictionary(
                view.workspace.projects.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
            let openCalls = (view.calls ?? []).filter { $0.state == .open }
            let callAgents = Set(openCalls.map(\.asker.agentId))
            for call in openCalls {
                needs.append(.call(host: host, call: call))
            }
            for agent in view.inbox.agents {
                guard agent.snoozedUntil == nil, agent.settledAt == nil else { continue }
                let projectName = agent.project.flatMap { projectById[$0] }
                if agent.group == .blocked || agent.turn?.state == .needsYou {
                    if !callAgents.contains(agent.agentId) {
                        needs.append(.agent(host: host, agent: agent))
                    }
                    continue
                }
                if agent.turn?.state == .working || agent.background {
                    working.append(HostAgentItem(host: host, agent: agent, projectName: projectName))
                } else {
                    agents.append(HostAgentItem(host: host, agent: agent, projectName: projectName))
                }
            }
            for project in view.workspace.projects {
                let active =
                    project.chief != nil || project.chiefHome != nil || (project.agents ?? 0) > 0
                    || view.sessions.contains { $0.project == project.id && $0.running }
                guard active else { continue }
                let rank: Int =
                    switch project.standing {
                    case .needsYou: 0
                    case .atWork: 1
                    default: 2
                    }
                projects.append(HostProjectItem(host: host, project: project, rank: rank))
            }
            for chat in view.recent where chat.agentId == nil {
                recent.append(HostRecentItem(host: host, chat: chat, projectName: projectById[chat.project]))
            }
        }

        needs.sort { $0.raisedAt > $1.raisedAt }
        projects.sort { $0.rank < $1.rank }
        recent.sort { $0.chat.activeAt > $1.chat.activeAt }
        return (needs, working, agents, projects, recent, uncached)
    }

    private func callProjectName(host: HostData, call: PersonCall) -> String {
        host.view?.workspace.projects.first { $0.path == call.project }?.name ?? folderName(call.project)
    }

    private func openProject(host: HostData, project: ProjectInfo) {
        Haptics.select()
        ShareExtension.noteOpenProject(core: host.device.core, project: project.id)
        Task { await Hub.shared.update(host.device.core) { $0.project = project.id } }
        onSelectHost(host.device.core)
    }

    private func resumeRecent(host: HostData, chat: RecentInfo) {
        let key = "\(host.device.core):\(chat.id)"
        guard resuming == nil else { return }
        guard host.device.access == .full else {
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
                Router.shared.push(.chat(core: host.device.core, agent: agentId))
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

    var body: some View {
        var order: [String] = []
        var groups: [String: [(host: HostData, session: SessionInfo)]] = [:]
        for host in hosts {
            guard let view = host.view else { continue }
            for session in view.sessions {
                let project = view.project(id: session.project)?.name ?? String(localized: "Other")
                if groups[project] == nil { order.append(project) }
                groups[project, default: []].append((host, session))
            }
        }

        return VStack(spacing: 0) {
            if order.isEmpty {
                EmptyState(icon: Icons.terminal, text: String(localized: "No terminals open."))
            }
            ForEach(order, id: \.self) { project in
                SectionLabel(project)
                Rows {
                    ForEach(groups[project] ?? [], id: \.session.id) { entry in
                        terminalRow(host: entry.host, session: entry.session)
                    }
                }
            }
        }
    }

    private func terminalRow(host: HostData, session: SessionInfo) -> some View {
        let title: String = {
            if let task = session.task { return task.label }
            if session.agentName != nil {
                return session.title ?? Catalog.label(session.agentType ?? "agent", core: host.device.core)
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
                    HostTag(name: host.name)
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

    private struct CallEntry: Identifiable {
        let host: HostData
        let call: PersonCall
        var id: String { "\(host.device.core):\(call.id)" }
    }

    var body: some View {
        let open: [CallEntry] = hosts.flatMap { host in
            HostCalls.of(host.device.core).open(in: nil).map { CallEntry(host: host, call: $0) }
        }
        .sorted { $0.call.raisedAt > $1.call.raisedAt }

        let settled: [CallEntry] = hosts.flatMap { host in
            HostCalls.of(host.device.core).settled(in: nil).map { CallEntry(host: host, call: $0) }
        }
        .sorted {
            ($0.call.outcome?.at ?? $0.call.answer?.at ?? $0.call.raisedAt)
                > ($1.call.outcome?.at ?? $1.call.answer?.at ?? $1.call.raisedAt)
        }

        VStack(alignment: .leading, spacing: 0) {
            if open.isEmpty {
                Text(CallWords.noCalls)
                    .font(Theme.ui(14))
                    .foregroundStyle(palette.tertiary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.vertical, 18)
                    .padding(.horizontal, 4)
            } else {
                Rows {
                    ForEach(open) { entry in
                        callRow(entry, place: projectName(entry)) {
                            HostTag(name: entry.host.name)
                            Text(Format.age(Format.date(millis: entry.call.raisedAt), now: now))
                                .monospacedDigit()
                                .foregroundStyle(palette.warn)
                        }
                    }
                }
                .padding(.top, 10)
            }
            if !settled.isEmpty {
                SectionLabel(text: CallWords.answered) { EmptyView() }
                    .padding(.top, 22)
                Rows {
                    ForEach(settled) { entry in
                        callRow(entry, place: nil) {
                            HostTag(name: entry.host.name)
                            Text(CallWords.cameOf(entry.call)).foregroundStyle(palette.tertiary).lineLimit(1)
                        }
                    }
                }
            }
        }
    }

    private func callRow<End: View>(
        _ entry: CallEntry, place: String?, @ViewBuilder end: () -> End
    ) -> some View {
        let call = entry.call
        let core = entry.host.device.core
        let press: (() -> Void)? = {
            if call.state == .open { return { Router.shared.push(.call(core: core, call: call.id)) } }
            guard entry.host.view?.chats.contains(where: { $0.agentId == call.asker.agentId }) == true else {
                return nil
            }
            return { Router.shared.push(.chat(core: core, agent: call.asker.agentId)) }
        }()
        return Row(
            title: CallWords.headline(call), place: place, onPress: press,
            mark: {
                AskerMark(
                    agentId: call.asker.agentId, provider: call.asker.cli,
                    chief: call.asker.chief == true, asking: call.state == .open)
            },
            end: { HStack(spacing: 6) { end() }.font(Theme.ui(12.5)).fixedSize() }
        )
        .opacity(entry.host.stale ? 0.55 : 1)
        .environment(\.faces, Faces(entry.host.view))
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
    @State private var query = ""
    @FocusState private var searching: Bool

    private struct Entry: Identifiable {
        let host: HostData
        let item: ArtifactItem
        var id: String { "\(host.device.core):\(item.id)" }
    }

    var body: some View {
        let words = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let terms = words.lowercased().split(whereSeparator: \.isWhitespace).map(String.init)
        let all: [Entry] = hosts.flatMap { host in
            HostArtifacts.of(host.device.core).items.compactMap { item in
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
        let loading = hosts.contains { $0.live.isOpen && HostArtifacts.of($0.device.core).loading } && all.isEmpty
        let openKey = hosts.filter(\.live.isOpen).map(\.device.core).joined(separator: ",")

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
        .task(id: "\(openKey)|\(words)") {
            if !words.isEmpty { try? await Task.sleep(for: .milliseconds(180)) }
            guard !Task.isCancelled else { return }
            await withTaskGroup(of: Void.self) { group in
                for host in hosts where host.live.isOpen {
                    let core = host.device.core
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
                Router.shared.push(.artifact(core: entry.host.device.core, id: item.id, title: item.title))
            },
            mark: {
                IconView(icon: Icons.presentation, size: 15)
                    .foregroundStyle(item.shared != nil ? palette.accent : palette.secondary)
            },
            end: {
                HStack(spacing: 6) {
                    HostTag(name: entry.host.name)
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
