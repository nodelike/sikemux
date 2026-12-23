import Foundation

/// Folding rules shared across transcript rows and the live activity bar for `Quiet` | `Compact` | `Full`.
enum ChatDetailFolding {
    /// Routine team/system or scheduled trigger rows that can tuck into a following `Worked for Ns` curtain in `Quiet`.
    static func isTuckableSystemRow(_ message: ChatMessage) -> Bool {
        if let team = message.team { return (team.shown ?? []).isEmpty }
        if let letters = message.letters, !letters.isEmpty {
            return letters.allSatisfy { $0.kind == .trigger && $0.trigger?.request == nil }
        }
        return false
    }

    /// Indices of routine system rows tucked into a following collapsed `Worked for Ns` curtain in `Quiet`.
    static func tuckedByFollowingWork(
        _ messages: [ChatMessage],
        detail: ChatDetail,
        isWorkOpen: (String) -> Bool
    ) -> Set<Int> {
        guard detail.normalized == .quiet else { return [] }
        var tucked = Set<Int>()
        for (index, row) in messages.enumerated() {
            guard row.role == .assistant, row.team == nil, let fold = row.fold, row.id == fold.id,
                !isWorkOpen(fold.id)
            else { continue }
            var cursor = index - 1
            while cursor >= 0, isTuckableSystemRow(messages[cursor]) {
                tucked.insert(cursor)
                cursor -= 1
            }
        }
        return tucked
    }

    /// Number of routine team/trigger messages tucked immediately before a folded assistant row.
    static func precedingSystemCount(_ messages: [ChatMessage], at index: Int) -> Int {
        guard index > 0 else { return 0 }
        var total = 0
        var prev = index - 1
        while prev >= 0, isTuckableSystemRow(messages[prev]) {
            total += messages[prev].letters?.count ?? 0
            prev -= 1
        }
        return total
    }

    /// First index of the trailing live assistant turn when a turn is currently running.
    static func liveTurnStart(_ messages: [ChatMessage], running: Bool) -> Int? {
        guard running else { return nil }
        var start = messages.count
        while start > 0 {
            let row = messages[start - 1]
            guard row.role == .assistant, row.fold == nil else { break }
            start -= 1
        }
        return start < messages.count ? start : nil
    }

    /// Whether a part in the trailing live turn tucks behind the live activity bar while `Quiet` is collapsed.
    /// Whether a transcript part is a failed tool call (never tucked behind `Worked for Ns`).
    static func isToolFailure(_ part: ChatPart) -> Bool {
        guard case .tool(let tool) = part else { return false }
        return tool.failure != nil || tool.tool.status == .failed
    }

    /// Failed tools, replies, notices, accounts, handoffs, pages, deliverables, apps, and gifs stay visible.
    static func partTuckedWhileLive(_ part: ChatPart) -> Bool {
        switch part {
        case .thought:
            return true
        case .tool(let tool):
            let hasDeliverables = !(tool.deliverables?.items.isEmpty ?? true)
            return tool.page == nil && !hasDeliverables && tool.app == nil && tool.gif == nil && tool.sent == nil
                && tool.failure == nil && tool.tool.status != .failed
        default:
            return false
        }
    }

    /// Whether the trailing live turn contains any thinking or routine tool work that can unfold.
    static func hasLiveWork(_ messages: [ChatMessage], running: Bool) -> Bool {
        guard let start = liveTurnStart(messages, running: running) else { return false }
        return messages[start...].contains { row in row.parts.contains(where: partTuckedWhileLive) }
    }

    /// Latest non-empty thought in the trailing live turn, collapsed to one preview line.
    static func liveThoughtPeek(_ messages: [ChatMessage], running: Bool) -> String? {
        guard let start = liveTurnStart(messages, running: running) else { return nil }
        for row in messages[start...].reversed() {
            for part in row.parts.reversed() {
                if case .thought(let thought) = part, let peek = thoughtPreview(thought.text) {
                    return peek
                }
            }
        }
        return nil
    }

    /// Collapses prose into a single trimmed preview line capped at `maxChars`.
    static func thoughtPreview(_ text: String, maxChars: Int = 88) -> String? {
        let words = text.split(whereSeparator: \.isWhitespace)
        guard !words.isEmpty else { return nil }
        let single = words.joined(separator: " ")
        guard single.count > maxChars else { return single }
        let clipped = String(single.prefix(maxChars - 1)).trimmingCharacters(in: .whitespaces)
        return "\(clipped)…"
    }

    /// First clean headline line extracted from an answered question.
    static func questionHeadline(_ question: String, maxChars: Int = 72) -> String? {
        for raw in question.components(separatedBy: .newlines) {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            let cleaned = trimmed.drop(while: { $0 == "#" || $0 == ">" || $0 == "*" || $0 == "-" || $0 == " " })
            let line = String(cleaned).trimmingCharacters(in: .whitespacesAndNewlines)
            guard !line.isEmpty else { continue }
            return thoughtPreview(line, maxChars: maxChars)
        }
        return nil
    }

    static func extraMessagesLabel(_ count: Int) -> String {
        count == 1 ? String(localized: "1 message") : String(localized: "\(count) messages")
    }

    static func attachmentCountLabel(_ count: Int) -> String {
        count == 1 ? String(localized: "1 attachment") : String(localized: "\(count) attachments")
    }

    static func isToolFailure(_ part: ToolPart) -> Bool {
        part.tool.status == .failed || part.failure != nil
    }

    /// Ensures a resumed agent name always displays with a single leading `@`.
    static func resumedHandle(chatName: String?, fallback: String?) -> String? {
        let raw =
            chatName?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
            ?? fallback?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        guard let raw else { return nil }
        let bare = String(raw.drop(while: { $0 == "@" })).trimmingCharacters(in: .whitespacesAndNewlines)
        return bare.isEmpty ? nil : "@\(bare)"
    }
}
