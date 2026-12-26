import Foundation

// A failed call used to be drawn above a shut fold in Quiet. This runs the app's own folding over a turn the core
// folded, whose `pnpm test src/auth` failed, once settled and once as if it were still running.

extension String {
    var nilIfEmpty: String? { isEmpty ? nil : self }
}

private struct Recorded: Decodable { let rows: [ChatMessage] }

@main
enum FailedCallFoldCheck {
    static func main() throws {
        let data = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
        let settled = try JSONDecoder().decode(Recorded.self, from: data).rows
        precondition(settled.contains { $0.fold != nil && $0.parts.contains(where: failed) }, "no failed call to fold")

        let shut = settled.map { row in drawn(row, RowFold.of(row, { _ in false }, nil)) }
        precondition(!shut.joined().contains(where: failed), "a settled turn shows its failed call while shut")
        precondition(!shut.joined().isEmpty, "a settled turn still shows its reply")

        let opened = settled.flatMap { row in drawn(row, RowFold.of(row, { _ in true }, nil)) }
        precondition(opened.contains(where: failed), "an opened turn shows its failed call")

        let live = settled.map { row in
            var row = row
            row.fold = nil
            return row
        }
        let running = live.flatMap { row in drawn(row, RowFold.of(row, liveTuck: true, { _ in false }, nil)) }
        precondition(!running.contains(where: failed), "a running turn shows its failed call while shut")

        try checkRunningTurn(CommandLine.arguments[2])
        try checkPreviewAdvances(CommandLine.arguments[2])
        print("ok")
    }

    /// A shut `Thinking · 1m 23s` line used to leave the message sent to an agent under it. This turn is still at work,
    /// with a thought and a message to @Kuro, and its first call is made to fail.
    private static func checkRunningTurn(_ path: String) throws {
        var rows = try JSONDecoder().decode(Recorded.self, from: Data(contentsOf: URL(fileURLWithPath: path))).rows
        let start = ChatDetailFolding.liveTurnStart(rows, running: true)!
        let broken = rows[start].parts.firstIndex { if case .tool(let tool) = $0 { tool.sent == nil } else { false } }!
        guard case .tool(var call) = rows[start].parts[broken] else { fatalError("no call to fail") }
        call.tool.status = .failed
        rows[start].parts[broken] = .tool(call)

        let work = rows[start...]
        let parts = work.flatMap(\.parts)
        precondition(parts.contains { if case .thought = $0 { true } else { false } }, "no thought to fold")
        precondition(
            parts.contains { if case .tool(let tool) = $0 { tool.sent != nil } else { false } }, "no message to fold")
        precondition(parts.contains(where: failed), "no failed call to fold")
        precondition(ChatDetailFolding.hasLiveWork(rows, running: true), "no line over the work")

        let shut = work.flatMap { row in drawn(row, RowFold.of(row, liveTuck: true, { _ in false }, nil)) }
        precondition(shut.isEmpty, "work leaked out from under a running turn's shut line")
        let thought = parts.compactMap { if case .thought(let thought) = $0 { thought.text } else { nil } }.last!
        let peek = ChatDetailFolding.liveThoughtPeek(rows, running: true)
        precondition(peek != nil, "the shut line lost its thought")
        let sentence = thought.components(separatedBy: ". ").last!
        precondition(
            peek?.hasSuffix("…") == true && sentence.hasPrefix(peek!.dropLast()), "stuck on the first sentence")

        let opened = work.flatMap { row in drawn(row, RowFold.of(row, { _ in false }, nil)) }
        precondition(opened.count == parts.count, "an opened running turn shows all its work")
        precondition(
            opened.allSatisfy(ChatDetailFolding.partTuckedWhileLive),
            "an opened running turn's work stands on the rail")
    }

    /// The preview used to hold a thought's opening words for as long as the thought grew.
    private static func checkPreviewAdvances(_ path: String) throws {
        var rows = try JSONDecoder().decode(Recorded.self, from: Data(contentsOf: URL(fileURLWithPath: path))).rows
        let start = ChatDetailFolding.liveTurnStart(rows, running: true)!
        guard case .thought(var first) = rows[start].parts[0] else { fatalError("no thought") }
        func steps(after earlier: [ChatPart], _ text: String) -> [String] {
            var steps: [String] = []
            for count in 1...text.count {
                first.text = String(text.prefix(count))
                rows[start].parts = earlier + [.thought(first)]
                guard let peek = ChatDetailFolding.liveThoughtPeek(rows, running: true) else { continue }
                if let last = steps.last, ChatDetailFolding.sameSentence(last, peek) { steps.removeLast() }
                steps.append(peek)
            }
            return steps
        }
        let text =
            "Hmm. The button is cut off. **Finding the width**\n\n1. Look in `src/auth`, e.g. the form. Then fix it"
        let expected = [
            "Hmm. The button is cut off.", "Finding the width", "1. Look in src/auth, e.g. the form.",
        ]
        precondition(steps(after: [], text) == expected, "the preview follows each finished sentence, once")

        first.text = "An earlier thought ended here"
        let earlier = [ChatPart.thought(first)]
        precondition(
            steps(after: earlier, "The next one is written. Now") == [
                "An earlier thought ended here", "The next one is written.",
            ], "a new thought takes over once it has a whole sentence")
    }

    private static func drawn(_ row: ChatMessage, _ fold: RowFold) -> [ChatPart] {
        guard !fold.hidden else { return [] }
        guard let kept = fold.kept else { return row.parts }
        return kept.map { row.parts[$0] }
    }

    private static func failed(_ part: ChatPart) -> Bool {
        guard case .tool(let tool) = part else { return false }
        return tool.failure != nil || tool.tool.status == .failed
    }
}
