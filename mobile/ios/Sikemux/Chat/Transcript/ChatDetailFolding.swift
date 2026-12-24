import Foundation

/// Folding rules shared across transcript rows and the live activity bar for `Quiet` | `Compact` | `Full`.
enum ChatDetailFolding {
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

    /// The live turn's latest thought as one preview line, until the agent writes something after it.
    static func liveThoughtPeek(_ messages: [ChatMessage], running: Bool) -> String? {
        guard let start = liveTurnStart(messages, running: running) else { return nil }
        for row in messages[start...].reversed() {
            for part in row.parts.reversed() {
                switch part {
                case .thought(let thought):
                    if let peek = thoughtPreview(thought.text) { return peek }
                case .text(let text):
                    if thoughtPreview(text.text) != nil { return nil }
                default: continue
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
