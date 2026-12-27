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

    /// Replies, notices, accounts, handoffs, pages, deliverables, apps, and gifs stay visible.
    static func partTuckedWhileLive(_ part: ChatPart) -> Bool {
        switch part {
        case .thought:
            return true
        case .tool(let tool):
            let hasDeliverables = !(tool.deliverables?.items.isEmpty ?? true)
            return tool.page == nil && !hasDeliverables && tool.app == nil && tool.gif == nil
        default:
            return false
        }
    }

    /// Whether the trailing live turn contains any thinking or routine tool work that can unfold.
    static func hasLiveWork(_ messages: [ChatMessage], running: Bool) -> Bool {
        guard let start = liveTurnStart(messages, running: running) else { return false }
        return messages[start...].contains { row in row.parts.contains(where: partTuckedWhileLive) }
    }

    /// The newest finished sentence the running turn has thought, until the agent writes something after it. Before any
    /// sentence is finished it is the one being written.
    static func liveThoughtPeek(_ messages: [ChatMessage], running: Bool) -> String? {
        guard let start = liveTurnStart(messages, running: running) else { return nil }
        var writing: String?
        var newest = true
        for row in messages[start...].reversed() {
            for part in row.parts.reversed() {
                switch part {
                case .thought(let thought):
                    let latest = latestSentence(thought.text, ended: !newest)
                    if let done = latest.done { return clipped(done) }
                    writing = writing ?? latest.writing
                case .text(let text):
                    if text.text.contains(where: { !$0.isWhitespace }) { return writing.map { clipped($0) } }
                default: break
                }
                newest = false
            }
        }
        return writing.map { clipped($0) }
    }

    /// Whether `next` is the same sentence as `shown` with more of it written.
    static func sameSentence(_ shown: String, _ next: String) -> Bool {
        next.hasPrefix(shown.hasSuffix("…") ? String(shown.dropLast()) : shown)
    }

    /// The last whole sentence or line near the end of a thought, and the one still being written. A few words alone
    /// ("Hmm.", "1.") join what follows them.
    private static func latestSentence(_ thought: String, ended: Bool) -> (done: String?, writing: String?) {
        var text = String(thought.suffix(1200))
        for mark in ["。", "！", "？"] { text = text.replacingOccurrences(of: mark, with: mark + " ") }
        for mark in ["**", "__", "`"] { text = text.replacingOccurrences(of: mark, with: "") }
        var done: String?
        var sentence = ""
        func finish() {
            guard sentence.count(where: { $0.isLetter || $0.isNumber }) >= 12 else { return }
            done = sentence
            sentence = ""
        }
        let lines = text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline)
        for (index, line) in lines.enumerated() {
            for word in line.drop(while: { "#-*> \t".contains($0) }).split(whereSeparator: \.isWhitespace) {
                let end = sentence.last { !"\"'”’)]".contains($0) }
                if let end, ".!?。！？".contains(end), word.first?.isLowercase != true { finish() }
                sentence += sentence.isEmpty ? String(word) : " \(word)"
            }
            if index < lines.count - 1 || ended { finish() }
        }
        return (done, sentence.isEmpty ? nil : sentence)
    }

    private static func clipped(_ words: String, maxChars: Int = 88) -> String {
        guard words.count > maxChars else { return words }
        return words.prefix(maxChars - 1).trimmingCharacters(in: .whitespaces) + "…"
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
