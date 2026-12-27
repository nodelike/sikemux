import Foundation

/// How a row of a run of messages between agents shows.
struct TeamRow {
    /// The run, by the row that names it.
    var id: String
    /// What its line says, on the first row of it held.
    var head: TeamLine?
    var hidden: Bool
    /// Which parts stay in view, or nil when the row shows whole.
    var shown: [Int]?
}

/// What a row draws while the work around it is folded: the line it carries, and the parts left in view.
struct RowFold {
    var summary: WorkFold?
    var hidden: Bool
    /// Which parts stay in view, or nil when the row shows whole.
    var kept: [Int]?

    static func of(
        _ row: ChatMessage, detail: ChatDetail = .quiet, liveTuck: Bool = false, stretches: Set<String> = [],
        _ open: (String) -> Bool, _ run: TeamRow?
    ) -> RowFold {
        // A stretch's trace stands in for its rows, so each keeps only what the core says stays, opened or not. The
        // message that woke the agent keeps nothing: the trace names it.
        if let fold = row.fold, stretches.contains(fold.id) {
            return RowFold(summary: row.id == fold.id ? fold : nil, hidden: fold.shown.isEmpty, kept: fold.shown)
        }
        if let run { return RowFold(summary: nil, hidden: run.hidden, kept: run.shown) }
        if detail == .quiet, let fold = row.fold {
            let summary = row.id == fold.id ? fold : nil
            if open(fold.id) { return RowFold(summary: summary, hidden: false, kept: nil) }
            return RowFold(summary: summary, hidden: fold.shown.isEmpty, kept: fold.shown)
        }
        if detail == .quiet && liveTuck {
            let kept = row.parts.enumerated().compactMap {
                ChatDetailFolding.partTuckedWhileLive($0.element) ? nil : $0.offset
            }
            if kept.count < row.parts.count {
                return RowFold(summary: nil, hidden: kept.isEmpty, kept: kept)
            }
        }
        return RowFold(summary: nil, hidden: false, kept: nil)
    }
}
