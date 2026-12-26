import Foundation

enum RunOpen { case closed, open, all }

/// The rows a transcript draws and how each one looks, from the core's folds and the ones the person opened.
enum ShownRows {
    /// How each row of a run shows, by the row. A run whose line is not held, as when rows after it were dropped,
    /// shows whole, as nothing could open it.
    static func teamRows(_ rows: [ChatMessage], _ how: (String) -> RunOpen) -> [String: TeamRow] {
        var found: [String: TeamRow] = [:]
        var at = 0
        while at < rows.count {
            guard let id = rows[at].team?.id else {
                at += 1
                continue
            }
            var end = at
            var line: TeamLine?
            while end < rows.count, rows[end].team?.id == id {
                line = rows[end].team?.line ?? line
                end += 1
            }
            let open = line != nil ? how(id) : .all
            var from = -1
            if open == .open, let line {
                from = (at..<end).first { rows[$0].id == line.from } ?? -1
            }
            for index in at..<end {
                let kept = rows[index].team?.shown ?? []
                found[rows[index].id] = TeamRow(
                    id: id, head: index == at ? line : nil,
                    hidden: open == .closed ? kept.isEmpty : index < from,
                    shown: open == .closed ? kept : nil)
            }
            at = end
        }
        return found
    }

    /// The quiet stretches in these rows, by the row that carries each one's line.
    static func stretches(_ rows: [ChatMessage]) -> Set<String> {
        var found = Set<String>()
        for row in rows {
            if let fold = row.fold, fold.stretch != nil, row.id == fold.id { found.insert(fold.id) }
        }
        return found
    }

    /// How wide the calls' verbs are in each of the agent's rows, the same down everything it did in one go.
    static func verbs(_ rows: [ChatMessage]) -> [String: CGFloat] {
        var found: [String: CGFloat] = [:]
        for run in rows.split(whereSeparator: { $0.role != .assistant }) {
            let width = TraceColumns.verb(run.flatMap(\.parts))
            for row in run { found[row.id] = width }
        }
        return found
    }

    /// The parts of a row that are drawn.
    static func parts(_ row: ChatMessage, _ look: RowLook) -> [ChatPart] {
        guard let kept = look.kept else { return row.parts }
        return row.parts.enumerated().filter { kept.contains($0.offset) }.map(\.element)
    }

    /// The parts a closed turn's reply draws apart from its calls, as the messages it sent are.
    static func apart(_ row: ChatMessage) -> Set<String> {
        guard row.team == nil, let fold = row.fold else { return [] }
        return Set(row.parts.enumerated().filter { fold.shown.contains($0.offset) }.map(\.element.id))
    }

    /// Joins the rail of a turn's work from each row into the next, and from the line it folds behind.
    static func joinRails(_ order: [String], _ entries: inout [String: RowEntry]) {
        var above: RowEntry?
        for id in order {
            guard var entry = entries[id] else { continue }
            let look = entry.look
            let folds = look.detail == .quiet && look.summary != nil
            if look.headline != nil || folds {
                // An opened stretch's own trace stands between the line and what the row says.
                entry.look.railFromAbove = !(look.workOpen && look.summary?.stretch != nil)
            } else if let before = above, look.summary == nil, look.team == nil,
                sameTurn(before.message, entry.message),
                edge(before, last: true), edge(entry, last: false)
            {
                entry.look.railFromAbove = true
                entries[before.message.id]?.look.railBelow = true
            }
            entries[id] = entry
            above = entry
        }
    }

    private static func sameTurn(_ above: ChatMessage, _ below: ChatMessage) -> Bool {
        above.role == .assistant && below.role == .assistant && above.meta == nil && below.opensTurn == nil
            && above.fold?.id == below.fold?.id && above.team?.id == below.team?.id
    }

    /// Whether the first or last thing a row draws is a line of its trace.
    private static func edge(_ entry: RowEntry, last: Bool) -> Bool {
        guard !entry.look.hidden, (entry.message.letters ?? []).isEmpty else { return false }
        let drawn = parts(entry.message, entry.look).filter { $0.hasVisibleContent(restored: nil) }
        guard let part = last ? drawn.last : drawn.first else { return false }
        return PartGroup.of([part], apart: apart(entry.message)).first?.traced(beside: entry.look.beside) == true
    }

    /// The parts of a row whose work is open that its line would fold, which stand on the rail.
    static func beside(_ row: ChatMessage, live: Bool) -> Set<String> {
        if let fold = row.fold {
            return Set(row.parts.enumerated().filter { !fold.shown.contains($0.offset) }.map(\.element.id))
        }
        guard live else { return [] }
        return Set(row.parts.filter(ChatDetailFolding.partTuckedWhileLive).map(\.id))
    }
}
