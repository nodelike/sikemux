import Foundation

struct DeckDecisionRecord: Identifiable, Equatable {
    let id: String
    let core: String
    let call: PersonCall
    let summary: String
    let snoozed: Bool
    var undoable: Bool
}

struct StoryDeckQuestion: Equatable {
    let heading: String?
    let body: String?
    let inlinePick: String?
    let inlineAgainst: String?
    let extraLines: [String]
}

/// What an ask says between its question and its choices.
struct StoryDeckContext: Equatable {
    let lines: [String]
    let against: [String]

    var isEmpty: Bool { lines.isEmpty && against.isEmpty }
}

enum StoryDeckRules {
    static let undoWindowMs = 3000

    static func answersWithUndo(_ call: PersonCall) -> Bool {
        call.tab == nil && call.place == nil
    }

    static func shortLabel(_ option: CallOption) -> String {
        let raw = option.label.trimmingCharacters(in: .whitespacesAndNewlines)
        return raw.count <= 24 ? raw : "\(raw.prefix(22).trimmingCharacters(in: .whitespaces))…"
    }

    static func pickOption(_ call: PersonCall) -> CallOption? {
        guard let pick = call.pick else { return nil }
        return call.options.first { $0.id == pick }
    }

    static func primaryOption(_ call: PersonCall, explicitChoice: [String]) -> CallOption? {
        if let id = explicitChoice.first, let option = call.options.first(where: { $0.id == id }) {
            return option
        }
        return pickOption(call) ?? call.options.first
    }

    static func primaryActionLabel(_ call: PersonCall, explicitChoice: [String]) -> String {
        let option = primaryOption(call, explicitChoice: explicitChoice)
        let short = option.map(shortLabel)
        return short.map { String(localized: "Go with \($0)") } ?? CallWords.goWithThis
    }

    static func composerHint(_ call: PersonCall) -> String {
        let handle = call.asker.name.replacingOccurrences(of: "@", with: "")
        return String(localized: "Answer @\(handle), or ask in chat…")
    }

    /// The evidence whose picture stands in for an artifact at the top of the card.
    static func leadEvidence(_ call: PersonCall) -> CallEvidence? {
        guard CallWords.pages(call).isEmpty, !call.options.contains(where: { $0.picture != nil }) else { return nil }
        return (call.evidence ?? []).first { $0.picture != nil }
    }

    /// What led to the ask and the case against it. A host that leaves these in the question has them read out of it.
    static func context(_ call: PersonCall, parsed: StoryDeckQuestion) -> StoryDeckContext {
        var lines: [String] = []
        if parsed.heading != nil, let body = parsed.body { lines.append(body) }
        lines += parsed.extraLines
        if !pickReasonSitsUnderChoice(call), let why = parsed.inlinePick { lines.append(why) }
        if let context = call.context { lines.append(context) }
        if let brief = call.brief { lines += [brief.tried, brief.shows, brief.cannotUndo] }
        let lead = leadEvidence(call)
        lines += (call.evidence ?? []).filter { $0.what != lead?.what }.map(\.what)
        let against = [parsed.inlineAgainst, call.against].compactMap { $0 }
        return StoryDeckContext(lines: paragraphs(lines), against: paragraphs(against))
    }

    /// The line under a choice: its own, else the reason the question gave for the pick.
    static func detail(_ option: CallOption, in call: PersonCall, parsed: StoryDeckQuestion) -> String? {
        let own = option.detail.map { paragraphs([$0]) } ?? []
        if !own.isEmpty { return own.joined(separator: "\n") }
        guard call.pick == option.id, pickReasonSitsUnderChoice(call), let why = parsed.inlinePick else { return nil }
        return paragraphs([why]).joined(separator: "\n").nonEmptyOrNil
    }

    /// The question's own reason for the pick goes under the picked choice only when that choice has no line of its own.
    private static func pickReasonSitsUnderChoice(_ call: PersonCall) -> Bool {
        guard let picked = pickOption(call) else { return false }
        return paragraphs([picked.detail ?? ""]).isEmpty
    }

    private static func paragraphs(_ blocks: [String]) -> [String] {
        var seen = Set<String>()
        return blocks.flatMap { $0.split(whereSeparator: \.isNewline) }
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty && seen.insert($0).inserted }
    }

    private static let shortHeadingMaxChars = 85
    private static let headingPrefix = "^#{1,6}\\s+"
    private static let inlinePickPrefix =
        "^(?:\\*{1,2}|#{1,6}\\s*)?(?:why this pick|pick|why|recommendation)\\s*[:.\\-—–]\\s*(?:\\*{1,2}\\s*)?"
    private static let inlineAgainstPrefix =
        "^(?:\\*{1,2}|#{1,6}\\s*)?(?:strongest point against|against it|against|tradeoff|risk)\\s*[:.\\-—–]\\s*(?:\\*{1,2}\\s*)?"

    static func parseQuestion(_ call: PersonCall) -> StoryDeckQuestion {
        let rawLines = call.question.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
        var pickLines: [String] = []
        var againstLines: [String] = []
        var mainLines: [String] = []

        for line in rawLines {
            if let rest = stripPrefix(line, pattern: inlinePickPrefix) {
                if !rest.isEmpty { pickLines.append(rest) }
            } else if let rest = stripPrefix(line, pattern: inlineAgainstPrefix) {
                if !rest.isEmpty { againstLines.append(rest) }
            } else {
                let clean = line.replacingOccurrences(of: headingPrefix, with: "", options: .regularExpression)
                mainLines.append(clean)
            }
        }

        let explicitTitle =
            call.title?.trimmingCharacters(in: .whitespacesAndNewlines).nonEmptyOrNil
            ?? call.headline?.trimmingCharacters(in: .whitespacesAndNewlines).nonEmptyOrNil
        let heading: String?
        let body: String?
        let extraLines: [String]

        if let explicitTitle {
            let first = mainLines.first
            let sameAsTitle =
                first.map { plainText($0).caseInsensitiveCompare(plainText(explicitTitle)) == .orderedSame } ?? false
            heading = explicitTitle
            if sameAsTitle {
                body = mainLines.count > 1 ? mainLines[1] : nil
                extraLines = Array(mainLines.dropFirst(2))
            } else {
                body = first
                extraLines = Array(mainLines.dropFirst())
            }
        } else {
            let first = mainLines.first
            let plainLen = first.map { plainText($0).count } ?? 0
            let splitAt = first.flatMap(firstSentenceEnd)
            if let first, plainLen <= shortHeadingMaxChars, splitAt == nil {
                heading = first
                body = mainLines.count > 1 ? mainLines[1] : nil
                extraLines = Array(mainLines.dropFirst(2))
            } else if let first, let end = splitAt {
                heading = String(first[..<end]).trimmingCharacters(in: .whitespaces)
                let rest = String(first[end...]).trimmingCharacters(in: .whitespaces)
                body = rest.isEmpty ? (mainLines.count > 1 ? mainLines[1] : nil) : rest
                extraLines = rest.isEmpty ? Array(mainLines.dropFirst(2)) : Array(mainLines.dropFirst())
            } else {
                heading = nil
                body = first
                extraLines = Array(mainLines.dropFirst())
            }
        }

        return StoryDeckQuestion(
            heading: heading,
            body: body,
            inlinePick: pickLines.isEmpty ? nil : pickLines.joined(separator: "\n"),
            inlineAgainst: againstLines.isEmpty ? nil : againstLines.joined(separator: "\n"),
            extraLines: extraLines
        )
    }

    static func optionLetter(_ index: Int) -> String {
        String(UnicodeScalar(UInt8(65 + index % 26)))
    }

    static func plainText(_ raw: String) -> String {
        let first =
            raw.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { !$0.isEmpty } ?? ""
        let stripped = first.replacingOccurrences(of: headingPrefix, with: "", options: .regularExpression)
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        if let parsed = try? AttributedString(markdown: stripped, options: options) {
            return String(parsed.characters)
        }
        return stripped
    }

    private static func stripPrefix(_ line: String, pattern: String) -> String? {
        guard let range = line.range(of: pattern, options: [.regularExpression, .caseInsensitive]) else { return nil }
        var rest = String(line[range.upperBound...]).trimmingCharacters(in: .whitespaces)
        if rest.hasPrefix("**") && rest.hasSuffix("**") && rest.count > 4 {
            rest = String(rest.dropFirst(2).dropLast(2))
        }
        return rest
    }

    private static func firstSentenceEnd(_ line: String) -> String.Index? {
        var inCode = false
        var index = line.startIndex
        while index < line.endIndex {
            let ch = line[index]
            let next = line.index(after: index)
            if ch == "`" {
                inCode.toggle()
            } else if !inCode && (ch == "." || ch == "?" || ch == "!") {
                let after = line[next...]
                let trimmed = after.drop(while: \.isWhitespace)
                if trimmed.startIndex > after.startIndex, let first = trimmed.first {
                    let startsSentence =
                        (!first.isLowercase && (first.isLetter || first.isNumber))
                        || first == "*" || first == "`" || first == "@" || first == "["
                    if startsSentence { return next }
                }
            }
            index = next
        }
        return nil
    }
}

extension String {
    fileprivate var nonEmptyOrNil: String? {
        let trimmed = trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}
