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

        print("ok")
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
