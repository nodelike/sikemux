import SwiftUI

/// Agents laid out as trees by each one's lead, as the Mac's rail lays them out (`app/src/agents/tree.rs`).
enum AgentTree {
    /// How deep a row is indented at most; rows below that stay at this depth and name their lead.
    static let deepest = 3
    /// Down the middle of a root row's mark, which sits 8pt into its row, and how far each level sits right of the
    /// one above.
    static let spine: CGFloat = 18.5
    static let indent: CGFloat = 22

    /// What sits at one level to a row's left.
    enum Line {
        case blank, through, tick, corner
    }

    struct Placed<Item> {
        let item: Item
        let depth: Int
        let lines: [Line]
        /// Its lead's id, when the row does not hang under its lead's row.
        let leadApart: String?
        /// Rows hang under it right below, so a line drops from its mark.
        let open: Bool
        /// How many hang below it at any depth.
        let below: Int
    }

    /// `items` as trees, every root at `root` depth, siblings in the order they come. One whose lead is not among them
    /// is a root and names its lead; the rows under a lead where `isFolded` returns true are left out.
    static func tree<Item>(
        _ items: [Item], id: (Item) -> String, lead: (Item) -> String?, root: Int,
        isFolded: (String) -> Bool = { _ in false }
    ) -> [Placed<Item>] {
        let ids = items.map(id)
        let leads = items.map(lead)
        let at = Dictionary(ids.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        let parent: [Int?] = leads.enumerated().map { index, lead in
            guard let lead, let up = at[lead], up != index else { return nil }
            return up
        }
        var children = Array(repeating: [Int](), count: items.count)
        for (index, up) in parent.enumerated() {
            if let up { children[up].append(index) }
        }
        var below = Array(repeating: 0, count: items.count)
        var placed = Array(repeating: false, count: items.count)
        var order: [(index: Int, depth: Int)] = []
        func walk(_ index: Int, _ depth: Int) -> Int {
            placed[index] = true
            order.append((index, depth))
            var count = 0
            for child in children[index] where !placed[child] {
                count += 1 + walk(child, depth + 1)
            }
            below[index] = count
            return count
        }
        for index in items.indices where parent[index] == nil { _ = walk(index, 0) }
        for index in items.indices where !placed[index] { _ = walk(index, 0) }
        var shown: [(index: Int, depth: Int)] = []
        var hiddenBelow: Int?
        for row in order {
            if let fold = hiddenBelow, row.depth > fold { continue }
            hiddenBelow = nil
            if below[row.index] > 0 && isFolded(ids[row.index]) { hiddenBelow = row.depth }
            shown.append(row)
        }
        let depths = shown.map { min(root + $0.depth, deepest) }
        let lines = linesOf(depths)
        return shown.enumerated().map { at, row in
            let drawn = depths[at]
            let deeper = root + row.depth > drawn
            return Placed(
                item: items[row.index], depth: drawn, lines: lines[at],
                leadApart: parent[row.index] != nil && !deeper ? nil : leads[row.index],
                open: at + 1 < depths.count && depths[at + 1] > drawn,
                below: below[row.index])
        }
    }

    /// The lines to the left of each row of a tree drawn at `depths`, top to bottom.
    static func linesOf(_ depths: [Int]) -> [[Line]] {
        var later = Array(repeating: false, count: depths.max() ?? 0)
        var lines = Array(repeating: [Line](), count: depths.count)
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

    /// The ids hanging, at any depth, above one of `from`, by each id's lead.
    static func above(_ leadOf: [String: String], from: [String]) -> Set<String> {
        var leads = Set<String>()
        for start in from {
            var at = leadOf[start]
            while let lead = at, leads.insert(lead).inserted { at = leadOf[lead] }
        }
        return leads
    }

    /// The top of the tree `id` hangs in among `ids`, by each id's lead.
    static func top(of id: String, _ leadOf: [String: String], among ids: Set<String>) -> String {
        var top = id
        for _ in 0..<ids.count {
            guard let lead = leadOf[top], ids.contains(lead) else { break }
            top = lead
        }
        return top
    }

    struct Rollup {
        let urgency: Int
        let activity: Int
    }

    struct RankedSubtree<Item> {
        let rootId: String
        let rollup: Rollup
        let items: [Item]
    }

    struct TeamRank: Comparable {
        let activity: Int
        let emptyChief: Bool
        let urgency: Int
        let seq: Int

        static func < (lhs: Self, rhs: Self) -> Bool {
            if lhs.activity != rhs.activity { return lhs.activity > rhs.activity }
            if lhs.emptyChief != rhs.emptyChief { return !lhs.emptyChief && rhs.emptyChief }
            if lhs.urgency != rhs.urgency { return lhs.urgency < rhs.urgency }
            return lhs.seq < rhs.seq
        }
    }

    static func urgencyRank(group: AgentGroup, turn: TurnState?, unread: Bool, failed: Bool) -> Int {
        if group == .blocked || turn?.state == .needsYou { return 0 }
        if group == .working || turn?.state == .working || turn?.state == .waiting { return 1 }
        if group == .done || unread || failed
            || (turn?.state == .done && turn?.seen != true)
            || turn?.state == .failed
        {
            return 2
        }
        return 3
    }

    static func urgencyRank(_ agent: AgentShown) -> Int {
        urgencyRank(group: agent.group, turn: agent.turn, unread: agent.unread, failed: agent.failed)
    }

    static func urgencyRank(_ worker: RemoteAgent) -> Int {
        urgencyRank(group: worker.group, turn: worker.turn, unread: worker.unread, failed: worker.failed)
    }

    static func activityAt(activeAt: Int?, turn: TurnState?, startedAt: Int?) -> Int {
        max(activeAt ?? 0, max(turn?.since ?? 0, startedAt ?? 0))
    }

    static func activityAt(_ agent: AgentShown) -> Int {
        activityAt(activeAt: agent.activeAt, turn: agent.turn, startedAt: agent.startedAt)
    }

    static func activityAt(_ worker: RemoteAgent) -> Int {
        activityAt(activeAt: worker.activeAt, turn: worker.turn, startedAt: worker.startedAt)
    }

    static func splitRankedSubtrees<Item>(
        _ items: [Item],
        id: (Item) -> String,
        lead: (Item) -> String?,
        urgency: (Item) -> Int,
        activity: (Item) -> Int,
        startedAt: (Item) -> Int
    ) -> [RankedSubtree<Item>] {
        orderSubtrees(
            items, id: id, lead: lead, urgency: urgency, activity: activity,
            startedAt: startedAt, rankRoots: true)
    }

    static func sortTree<Item>(
        _ items: [Item],
        id: (Item) -> String,
        lead: (Item) -> String?,
        urgency: (Item) -> Int,
        activity: (Item) -> Int,
        startedAt: (Item) -> Int
    ) -> [Item] {
        orderSubtrees(
            items, id: id, lead: lead, urgency: urgency, activity: activity,
            startedAt: startedAt, rankRoots: true
        ).flatMap(\.items)
    }

    static func sortChildTree<Item>(
        _ items: [Item],
        id: (Item) -> String,
        lead: (Item) -> String?,
        startedAt: (Item) -> Int
    ) -> [Item] {
        orderSubtrees(
            items, id: id, lead: lead, urgency: { _ in 3 }, activity: { _ in 0 },
            startedAt: startedAt, rankRoots: false
        ).flatMap(\.items)
    }

    private static func orderSubtrees<Item>(
        _ items: [Item],
        id: (Item) -> String,
        lead: (Item) -> String?,
        urgency: (Item) -> Int,
        activity: (Item) -> Int,
        startedAt: (Item) -> Int,
        rankRoots: Bool
    ) -> [RankedSubtree<Item>] {
        guard !items.isEmpty else { return [] }
        let ids = items.map(id)
        let leads = items.map(lead)
        let urgencies = items.map(urgency)
        let activities = items.map(activity)
        let starts = items.map(startedAt)
        let at = Dictionary(ids.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        let parent: [Int?] = leads.enumerated().map { index, lead in
            guard let lead, let up = at[lead], up != index else { return nil }
            return up
        }
        var children = Array(repeating: [Int](), count: items.count)
        for (index, up) in parent.enumerated() {
            if let up { children[up].append(index) }
        }

        var rollups: [Rollup?] = Array(repeating: nil, count: items.count)
        var visiting = Array(repeating: false, count: items.count)
        func computeRollup(_ index: Int) -> Rollup {
            if let cached = rollups[index] { return cached }
            let own = Rollup(urgency: urgencies[index], activity: activities[index])
            if visiting[index] { return own }
            visiting[index] = true
            var bestUrgency = own.urgency
            var bestActivity = own.activity
            for child in children[index] {
                let sub = computeRollup(child)
                if sub.urgency < bestUrgency { bestUrgency = sub.urgency }
                if sub.activity > bestActivity { bestActivity = sub.activity }
            }
            visiting[index] = false
            let result = Rollup(urgency: bestUrgency, activity: bestActivity)
            rollups[index] = result
            return result
        }
        for index in items.indices { _ = computeRollup(index) }

        func comesBefore(_ lhs: Int, _ rhs: Int) -> Bool {
            let a = rollups[lhs] ?? Rollup(urgency: 3, activity: 0)
            let b = rollups[rhs] ?? Rollup(urgency: 3, activity: 0)
            if a.activity != b.activity { return a.activity > b.activity }
            if a.urgency != b.urgency { return a.urgency < b.urgency }
            if activities[lhs] != activities[rhs] { return activities[lhs] > activities[rhs] }
            return ids[lhs] < ids[rhs]
        }
        func childComesBefore(_ lhs: Int, _ rhs: Int) -> Bool {
            if starts[lhs] != starts[rhs] { return starts[lhs] > starts[rhs] }
            return ids[lhs] < ids[rhs]
        }
        for index in children.indices { children[index].sort(by: childComesBefore) }
        let roots = items.indices.filter { parent[$0] == nil }
            .sorted(by: rankRoots ? comesBefore : childComesBefore)

        var placed = Array(repeating: false, count: items.count)
        func gather(_ index: Int, into bucket: inout [Item]) {
            guard !placed[index] else { return }
            placed[index] = true
            bucket.append(items[index])
            for child in children[index] { gather(child, into: &bucket) }
        }

        var subtrees: [RankedSubtree<Item>] = []
        for root in roots where !placed[root] {
            var bucket: [Item] = []
            gather(root, into: &bucket)
            subtrees.append(
                RankedSubtree(
                    rootId: ids[root],
                    rollup: rollups[root] ?? Rollup(urgency: 3, activity: 0),
                    items: bucket))
        }
        for index in items.indices where !placed[index] {
            var bucket: [Item] = []
            gather(index, into: &bucket)
            subtrees.append(
                RankedSubtree(
                    rootId: ids[index],
                    rollup: rollups[index] ?? Rollup(urgency: 3, activity: 0),
                    items: bucket))
        }
        return subtrees
    }
}

/// The spines, ticks and corners that hang a row under its lead, and the line dropping from its mark to its team.
struct TreeLines: ViewModifier {
    @Environment(\.palette) private var palette
    var depth = 0
    var lines: [AgentTree.Line] = []
    var open = false

    func body(content: Content) -> some View {
        content
            .padding(.leading, AgentTree.indent * CGFloat(depth))
            .background(alignment: .topLeading) {
                TreePath(depth: depth, lines: lines, open: open).stroke(palette.treeSpine, lineWidth: 1)
            }
    }
}

private struct TreePath: Shape {
    let depth: Int
    let lines: [AgentTree.Line]
    let open: Bool
    private let overlap: CGFloat = 0.5

    func path(in rect: CGRect) -> Path {
        let middle = rect.midY
        let x = { (level: Int) in AgentTree.spine + AgentTree.indent * CGFloat(level) }
        var path = Path()
        for (level, line) in lines.enumerated() {
            let spine = x(level)
            switch line {
            case .blank:
                break
            case .through, .tick:
                path.move(to: CGPoint(x: spine, y: -overlap))
                path.addLine(to: CGPoint(x: spine, y: rect.maxY + overlap))
                if line == .tick {
                    path.move(to: CGPoint(x: spine, y: middle))
                    path.addLine(to: CGPoint(x: spine + 8, y: middle))
                }
            case .corner:
                path.move(to: CGPoint(x: spine, y: -overlap))
                path.addLine(to: CGPoint(x: spine, y: middle - 4))
                path.addQuadCurve(to: CGPoint(x: spine + 4, y: middle), control: CGPoint(x: spine, y: middle))
                path.addLine(to: CGPoint(x: spine + 8, y: middle))
            }
        }
        if open {
            path.move(to: CGPoint(x: x(depth), y: middle + 12))
            path.addLine(to: CGPoint(x: x(depth), y: rect.maxY + overlap))
        }
        return path
    }
}

/// The chevron that folds the team under a row, with how many it hides while folded, as the Mac's rail counts them.
struct TreeFold: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    let agentId: String
    let count: Int

    var body: some View {
        let open = Folded.shared.isTeamOpen(agentId)
        Button {
            Haptics.select()
            Folded.shared.toggleTeam(agentId)
        } label: {
            HStack(spacing: 4) {
                if !open {
                    Text(verbatim: "+\(count)")
                        .font(Theme.ui(11, .medium))
                        .monospacedDigit()
                        .foregroundStyle(palette.tertiary)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(palette.active, in: Capsule())
                }
                IconView(icon: Icons.chevron, size: 12)
                    .foregroundStyle(palette.tertiary)
                    .rotationEffect(.degrees(open ? 90 : 0))
                    .animation(still ? nil : .snappy(duration: 0.2), value: open)
            }
            .padding(.leading, 6)
            .frame(minHeight: 36)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(verbatim: "+\(count)"))
        .accessibilityValue(open ? "Open" : "Folded")
    }
}
