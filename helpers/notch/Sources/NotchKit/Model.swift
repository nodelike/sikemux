import Foundation

extension DeviceView {
    static let empty = DeviceView(
        workspace: Workspace(projects: [], launchers: [], palette: [:]), attentions: [],
        inbox: Inbox(items: [], working: 0, remoteAgents: [], agents: [], rollup: nil, teamNeedsYou: nil), calls: [],
        faceStyle: FaceStyle(motion: true), load: nil, voiceCall: nil
    )

    /// Compares only the fields the notch renders so raw host load jitter does not wake the UI.
    static func sameNotchContent(_ lhs: DeviceView, _ rhs: DeviceView) -> Bool {
        lhs.workspace == rhs.workspace
            && lhs.attentions == rhs.attentions
            && lhs.inbox == rhs.inbox
            && lhs.calls == rhs.calls
            && lhs.faceStyle == rhs.faceStyle
            && lhs.busy == rhs.busy
            && lhs.voiceCall == rhs.voiceCall
    }

    /// Something the person should see at once: an ask, a call, a voice call starting, moving on or
    /// ending, or an agent opening, closing or changing state.
    func isUrgent(after last: DeviceView) -> Bool {
        attentions != last.attentions || calls != last.calls
            || voiceCall?.sessionId != last.voiceCall?.sessionId || voiceCall?.phase != last.voiceCall?.phase
            || voiceCall?.muted != last.voiceCall?.muted
            || !inbox.agents.elementsEqual(last.inbox.agents) { $0.agentId == $1.agentId && $0.turn?.state == $1.turn?.state }
            || !inbox.items.elementsEqual(last.inbox.items) { $0.id == $1.id && $0.kind == $1.kind && $0.tier == $1.tier }
    }
}

enum Mark: Hashable {
    case needs, working, done, failed, idle
    /// A ring filling as a wait on CI or the checks runs, once its length is known, and the
    /// timer of any other wait.
    case waiting, timer
    /// A hollow ring: the turn stopped short.
    case stopped

    /// The mark for how an agent's turn stands, as the core sends it; none for a state this
    /// build does not know, or a finished turn the person has seen.
    init?(turn: TurnState) {
        switch turn.state {
        case .working: self = .working
        case .waiting: self = turn.wait.map(Mark.fills) == true ? .waiting : .timer
        case .needsYou: self = .needs
        case .done:
            if turn.seen == true { return nil }
            self = .done
        case .failed: self = .failed
        case .stopped: self = .stopped
        case .unknown: return nil
        }
    }

    /// Whether a wait shows the ring: one on CI or the checks whose length is known.
    static func fills(_ wait: TurnWait) -> Bool {
        (wait.kind == .ci || wait.kind == .check) && (wait.expectedMs ?? 0) > 0
    }
}

enum Rollup: Hashable {
    /// The calls waiting on the person, which stand in for needs you while there are any.
    case calls
    case mark(Mark)
    case subagents

    /// Totals show their count even at one; a state shows it only past one.
    func showsCount(_ count: Int) -> Bool {
        if case .mark = self { return count > 1 }
        return true
    }
}

struct Ask: Equatable {
    let attentionId: String
    /// The command it wants to run, or what the tool call is called when it is not a command.
    let command: String
    let isCommand: Bool
    let allowOnce: String?
    let allowAlways: String?
    let reject: String?

    init(_ attention: Attention) {
        let choices = attention.choices
        attentionId = attention.id
        command = choices.command ?? choices.title ?? "a tool"
        isCommand = choices.command != nil
        allowOnce = choices.allowOnce
        allowAlways = choices.allowAlways
        reject = choices.reject
    }
}

/// One row of the island: an open agent as the core shows it, with what the inbox says about it, or an item of an
/// agent on another host.
struct Entry: Identifiable, Equatable {
    let id: String
    let item: InboxItem?
    let agent: AgentShown?
    let ask: Ask?
    var question: AgentQuestion? = nil
    var host: String? = nil
    var reachable: Bool = true
    var depth: Int = 0
    var leadName: String? = nil
    var teamNeedsYou: Bool = false
    /// The line at each level to its left that hangs it under its lead, as the rail draws them.
    var lines: [TreeLine] = []
    /// Rows hang under it right below, so a line drops from its mark.
    var open = false

    init(
        item: InboxItem?,
        agent: AgentShown?,
        ask: Ask?,
        question: AgentQuestion? = nil,
        host: String? = nil,
        reachable: Bool = true,
        depth: Int = 0,
        leadName: String? = nil,
        teamNeedsYou: Bool = false
    ) {
        self.id = item?.id ?? "agent:\(agent?.agentId ?? "")"
        self.item = item
        self.agent = agent
        self.ask = ask
        self.question = question
        self.host = host
        self.reachable = reachable
        self.depth = depth
        self.leadName = leadName
        self.teamNeedsYou = teamNeedsYou
    }

    var agentId: String? { agent?.agentId ?? item?.agentId }
    var name: String? { item?.name ?? agent?.name }
    var lead: String? { agent?.lead }
    var provider: String { item?.cli ?? agent?.cli ?? "" }
    var project: String { item?.projectName ?? agent?.projectName ?? "" }
    /// The workspace project it is in, by id, which tells apart two projects of one name.
    var projectId: String? { agent?.project ?? item?.project }
    /// What the core says its row leads with; an agent the inbox has nothing about goes by its title.
    var title: String { item?.heading ?? (isChief ? "Chief of staff" : agent?.title) ?? "" }
    /// The attempt its agent is retrying a failed request on, 0 when it did not say.
    var reconnecting: Int? { agent?.reconnecting }
    /// Subagents, and shells or monitors, its agent still has going.
    var subagents: Int { agent?.subagents ?? 0 }
    var tasks: Int { agent?.tasks ?? 0 }
    /// When its agent was last named with `@` or messaged by another agent.
    var calledAt: Int? { agent?.calledAt }
    /// It is its project's chief, @Chief.
    var isChief: Bool { agent?.chief == true }
    var isChat: Bool { agentId != nil && session == nil && !provider.isEmpty }
    var session: Int? { agent?.session ?? item?.session }
    var since: Date? { item.map { Date(timeIntervalSince1970: Double($0.at) / 1000) } }

    var mark: Mark {
        if let agent {
            return agent.turn.flatMap(Mark.init(turn:)) ?? .idle
        }
        return switch item?.tier {
        case .needs: .needs
        case .progress: .working
        case .review, .finished: item?.kind == .failed ? .failed : .done
        case .unknown, nil: .idle
        }
    }

    /// It stands as a card with the permission it asks for, rather than as a row.
    var showsAsk: Bool { mark == .needs && ask != nil }

    /// Whether it stands as `other` does, so only words, counts or times differ.
    func standsLike(_ other: Entry) -> Bool {
        id == other.id && depth == other.depth && lines == other.lines && open == other.open
            && mark == other.mark && showsAsk == other.showsAsk
    }

    /// What the item says, and for a question why it reached the person rather than its lead.
    var what: String {
        [item?.about == nil ? nil : item?.what, question?.viaNote]
            .compactMap { $0 }.joined(separator: " · ")
    }
}

/// What sits at one level to a row's left, as the rail draws it (`app/src/agents/tree.rs`).
enum TreeLine: Equatable {
    /// Nothing at this level.
    case blank
    /// A spine passing by to a later row of an agent above.
    case through
    /// A tick to this row, with the spine going on to a later sibling.
    case tick
    /// A corner to this row, the last of its siblings.
    case corner

    /// The lines to the left of each row of a tree drawn at `depths`, top to bottom.
    static func of(_ depths: [Int]) -> [[TreeLine]] {
        var later = Array(repeating: false, count: depths.max() ?? 0)
        var lines = Array(repeating: [TreeLine](), count: depths.count)
        for (index, depth) in depths.enumerated().reversed() {
            lines[index] = (0..<depth).map { level in
                switch (level + 1 == depth, later[level]) {
                case (true, true): .tick
                case (true, false): .corner
                case (false, true): .through
                case (false, false): .blank
                }
            }
            for level in depth..<later.count { later[level] = false }
            if depth > 0 { later[depth - 1] = true }
        }
        return lines
    }
}

/// What the core calls each agent, from the catalog it sends once the island connects.
enum AgentCatalog {
    static var names: [String: String] = [:]
}

func agentName(_ provider: String) -> String {
    AgentCatalog.names[provider] ?? provider.capitalized
}

extension DeviceView {
    /// The load against the cores and agents' builds while this Mac is overloaded, as its row says them.
    var busy: String? {
        guard let load, load.overloaded == true else { return nil }
        let builds = load.builds?.count ?? 0
        let average = load.loadAverage.map { "load \($0) on \(load.cores) cores" }
        let counted = builds == 0 ? nil : builds == 1 ? "1 build" : "\(builds) builds"
        return [average, counted].compactMap { $0 }.joined(separator: " · ")
    }

    /// Every open agent in the main list once, in the order the core lists them on every device, each with what the inbox says about it
    /// and the question it asks from `questions`. Agents on other hosts the inbox lists follow, while their host is in reach; items
    /// that are not about an agent are left out.
    func entries(_ questions: [AgentQuestion]) -> [Entry] {
        let localAgents = inbox.agents.filter { $0.snoozedUntil == nil && $0.settledAt == nil }
        let localIds = Set(localAgents.map(\.agentId))
        let outOfReach = inbox.remoteAgents.filter { !$0.reachable && !localIds.contains($0.agentId) }.map(\.agentId)
        let hidden = Set(inbox.agents.map(\.agentId)).subtracting(localIds).union(outOfReach)
        let remoteById = Dictionary(
            inbox.remoteAgents
                .filter { $0.snoozedUntil == nil && $0.settledAt == nil && !hidden.contains($0.agentId) }
                .map { ($0.agentId, $0) },
            uniquingKeysWith: { first, _ in first }
        )
        let remotes = inbox.remoteAgents
            .filter { $0.snoozedUntil == nil && $0.settledAt == nil && !localIds.contains($0.agentId) && !hidden.contains($0.agentId) }
            .map { $0.shown }
        let agents = localAgents + remotes
        let listed = Set(agents.map(\.agentId))
        var seen = Set<String>()
        let others = inbox.items.compactMap(\.agentId)
            .filter { !listed.contains($0) && !hidden.contains($0) && seen.insert($0).inserted }
        let teamNeeds = Set(inbox.teamNeedsYou ?? [])
        let projectsById = Dictionary(workspace.projects.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let itemsByAgentId = Dictionary(
            inbox.items.compactMap { item in item.agentId.map { ($0, item) } },
            uniquingKeysWith: { first, _ in first }
        )
        let agentsById = Dictionary(agents.map { ($0.agentId, $0) }, uniquingKeysWith: { first, _ in first })
        let attentionsById = Dictionary(attentions.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let questionsById = Dictionary(questions.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let entries = (agents.map(\.agentId) + others).map { agentId in
            let item = itemsByAgentId[agentId]
            let agent = agentsById[agentId]
            let remote = remoteById[agentId]
            let projectId = agent?.project ?? item?.project
            let chiefHome = (agent?.chief == true) ? projectId.flatMap { projectsById[$0]?.chiefHome } : nil
            let host = remote?.host ?? item?.host ?? chiefHome?.hostName
            let reachable = remote?.reachable ?? (chiefHome.map { $0.awaySince == nil } ?? true)
            let needsTeam = (agent?.chief == true) && projectId.map { teamNeeds.contains($0) } == true
            return Entry(
                item: item,
                agent: agent,
                ask: item?.requestId.flatMap { attentionsById[$0] }.map(Ask.init),
                question: item?.questionId.flatMap { questionsById[$0] },
                host: host,
                reachable: reachable,
                teamNeedsYou: needsTeam
            )
        }
        return inGlobalTrees(entries)
    }

    func inGlobalTrees(_ entries: [Entry]) -> [Entry] {
        let namesById = Dictionary(
            entries.compactMap { entry -> (String, String)? in
                guard let id = entry.agentId, let name = entry.name else { return nil }
                return (id, name)
            },
            uniquingKeysWith: { first, _ in first }
        )
        return Self.withHierarchy(entries, rootDepth: 0, namesById: namesById)
    }

    private static let maxDepth = 3

    private static func urgencyRank(_ entry: Entry) -> Int {
        if let agent = entry.agent {
            if agent.group == .blocked || agent.turn?.state == .needsYou { return 0 }
            if agent.group == .working || agent.turn?.state == .working || agent.turn?.state == .waiting { return 1 }
            if agent.group == .done
                || agent.failed
                || (agent.turn?.state == .done && agent.turn?.seen != true)
                || agent.turn?.state == .failed
            {
                return 2
            }
            return 3
        }
        return switch entry.item?.tier {
        case .needs: 0
        case .progress: 1
        case .review, .finished: 2
        case .unknown, nil: 3
        }
    }

    private static func activityAt(_ entry: Entry) -> Int {
        max(
            entry.agent?.activeAt ?? 0,
            max(
                entry.agent?.turn?.since ?? 0,
                max(entry.agent?.startedAt ?? 0, entry.item?.at ?? 0)
            )
        )
    }

    private static func withHierarchy(_ rows: [Entry], rootDepth: Int, namesById: [String: String]) -> [Entry] {
        let indexById = Dictionary(
            rows.enumerated().compactMap { ix, row in row.agentId.map { ($0, ix) } },
            uniquingKeysWith: { first, _ in first }
        )
        let parent: [Int?] = rows.enumerated().map { ix, row in
            guard let lead = row.lead, let parentIx = indexById[lead], parentIx != ix else { return nil }
            return parentIx
        }
        var children = Array(repeating: [Int](), count: rows.count)
        for (ix, lead) in parent.enumerated() {
            if let lead { children[lead].append(ix) }
        }
        let ownUrgency = rows.map(urgencyRank)
        let ownActivity = rows.map(activityAt)
        var rollups: [(Int, Int)?] = Array(repeating: nil, count: rows.count)
        var visiting = Array(repeating: false, count: rows.count)
        func computeRollup(_ ix: Int) -> (Int, Int) {
            if let cached = rollups[ix] { return cached }
            let own = (ownUrgency[ix], ownActivity[ix])
            if visiting[ix] { return own }
            visiting[ix] = true
            var best = own
            for child in children[ix] {
                let sub = computeRollup(child)
                best.0 = min(best.0, sub.0)
                best.1 = max(best.1, sub.1)
            }
            visiting[ix] = false
            rollups[ix] = best
            return best
        }
        for ix in rows.indices { _ = computeRollup(ix) }
        func comesBefore(_ lhs: Int, _ rhs: Int) -> Bool {
            let a = rollups[lhs] ?? (3, 0)
            let b = rollups[rhs] ?? (3, 0)
            if a.1 != b.1 { return a.1 > b.1 }
            if a.0 != b.0 { return a.0 < b.0 }
            let ownA = ownActivity[lhs]
            let ownB = ownActivity[rhs]
            if ownA != ownB { return ownA > ownB }
            return lhs < rhs
        }
        func childComesBefore(_ lhs: Int, _ rhs: Int) -> Bool {
            let startA = rows[lhs].agent?.startedAt ?? 0
            let startB = rows[rhs].agent?.startedAt ?? 0
            if startA != startB { return startA > startB }
            let idA = rows[lhs].agentId ?? rows[lhs].id
            let idB = rows[rhs].agentId ?? rows[rhs].id
            if idA != idB { return idA < idB }
            return lhs < rhs
        }
        for ix in children.indices {
            children[ix].sort(by: childComesBefore)
        }
        let roots = rows.indices.filter { parent[$0] == nil }.sorted(by: comesBefore)
        var placed = Array(repeating: false, count: rows.count)
        var order: [(Int, Int)] = []
        func walk(_ ix: Int, _ depth: Int) {
            placed[ix] = true
            order.append((ix, depth))
            for child in children[ix] where !placed[child] {
                walk(child, depth + 1)
            }
        }
        for ix in roots where !placed[ix] {
            walk(ix, 0)
        }
        for ix in rows.indices where !placed[ix] {
            walk(ix, 0)
        }
        let depths = order.map { min(rootDepth + $0.1, Self.maxDepth) }
        let lines = TreeLine.of(depths)
        return order.enumerated().map { at, placed in
            let (ix, depth) = placed
            var entry = rows[ix]
            let raw = rootDepth + depth
            let drawn = depths[at]
            entry.depth = drawn
            entry.lines = lines[at]
            entry.open = at + 1 < depths.count && depths[at + 1] > drawn
            if let lead = entry.lead, parent[ix] == nil || raw > drawn {
                entry.leadName = namesById[lead]
            }
            return entry
        }
    }
}

private extension RemoteAgent {
    var shown: AgentShown {
        AgentShown(
            agentId: agentId, chief: chief, name: name, cli: cli, title: title, titled: titled,
            session: session, group: group, turn: turn, subagents: subagents, tasks: tasks,
            failed: failed, activeAt: activeAt, startedAt: startedAt, nextTrigger: nextTrigger,
            calledAt: calledAt, face: face, lead: lead, project: project, projectName: projectName,
            reconnecting: reconnecting, snoozedUntil: snoozedUntil, settledAt: settledAt
        )
    }
}

/// The model and effort pickers a launcher's last session offered, as the core reads them.
struct LauncherConfig: Equatable {
    let model: ConfigPicker?
    let effort: ConfigPicker?

    init(_ launcher: LauncherInfo?) {
        model = launcher?.model
        effort = launcher?.effort
    }
}
