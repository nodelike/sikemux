import Foundation

enum DeckComposerMode: Equatable {
    case withPick
    case offerPick
    case plainNoteOnly
    case heldQuestion
    case doOptionBound
    case doMessageOpen
    case secretAnswer
}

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

enum StoryDeckRules {
    static let undoWindowMs = 3000
    static let holdConfirmSeconds = 0.8
    static let swipeNeverApproves = String(localized: "A swipe never approves this one.")
    static let keepHolding = String(localized: "Keep holding to approve.")

    private static let safeOptionTokens: Set<String> = [
        "hold", "cancel", "no", "skip", "decline", "deny", "wait", "notdoing", "not_doing", "reject",
    ]

    static func isHighStakes(_ call: PersonCall) -> Bool {
        call.kind == .money || call.kind == .access || call.place != nil
    }

    static func canSwipeApprove(_ call: PersonCall) -> Bool {
        !isHighStakes(call) && call.kind != .do && call.secret != true
    }

    static func requiresHoldToConfirm(_ call: PersonCall, optionId: String?) -> Bool {
        guard isHighStakes(call) else { return false }
        guard let optionId else { return true }
        let normalized = optionId.lowercased().replacingOccurrences(of: "-", with: "")
        if safeOptionTokens.contains(normalized) { return false }
        guard let option = call.options.first(where: { $0.id == optionId }) else { return true }
        let label = option.label.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return !label.hasPrefix("hold")
            && !label.hasPrefix("cancel")
            && !label.hasPrefix("don't")
            && !label.hasPrefix("do not")
            && !label.hasPrefix("wait")
            && !label.hasPrefix("decline")
    }

    static func kindLabel(_ call: PersonCall) -> String {
        if call.place != nil { return String(localized: "Production") }
        switch call.kind {
        case .money: return String(localized: "Money")
        case .access: return String(localized: "Access")
        case .do: return String(localized: "Action")
        case .look: return String(localized: "Look")
        default: return String(localized: "Taste")
        }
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
        if call.kind == .look { return CallWords.seen }
        let option = primaryOption(call, explicitChoice: explicitChoice)
        let short = option.map(shortLabel)
        let gated = requiresHoldToConfirm(call, optionId: option?.id)
        if call.kind == .do { return short ?? CallWords.done }
        if gated {
            return short.map { String(localized: "Hold to approve: \($0)") }
                ?? String(localized: "Hold to approve")
        }
        return short.map { String(localized: "Go with \($0)") } ?? CallWords.goWithThis
    }

    static func composerMode(_ call: PersonCall, explicitChoice: [String]) -> DeckComposerMode {
        if call.secret == true { return .secretAnswer }
        if isHighStakes(call) { return .heldQuestion }
        if call.kind == .do { return explicitChoice.isEmpty ? .doMessageOpen : .doOptionBound }
        if !explicitChoice.isEmpty { return .withPick }
        if pickOption(call) != nil { return .offerPick }
        return .plainNoteOnly
    }

    static func composerHint(_ call: PersonCall, mode: DeckComposerMode) -> String {
        let handle = call.asker.name.replacingOccurrences(of: "@", with: "")
        switch mode {
        case .secretAnswer: return CallWords.secretField
        case .heldQuestion: return String(localized: "Ask @\(handle) a question…")
        case .doMessageOpen: return String(localized: "Message @\(handle)…")
        case .doOptionBound: return CallWords.addNote
        case .withPick: return String(localized: "Add a note for @\(handle)…")
        case .offerPick, .plainNoteOnly: return String(localized: "Write your own answer or note…")
        }
    }

    static func composerFooterNote(_ mode: DeckComposerMode, hasText: Bool, hasFiles: Bool) -> String {
        switch mode {
        case .secretAnswer: return String(localized: "Sent privately")
        case .heldQuestion: return String(localized: "Ask stays held until you approve")
        case .doMessageOpen: return String(localized: "Ask stays open")
        case .doOptionBound: return String(localized: "Closes ask on send")
        case .withPick:
            return (hasText || hasFiles)
                ? String(localized: "Sends your pick and note")
                : String(localized: "Sends your pick")
        case .offerPick, .plainNoteOnly:
            return String(localized: "Note only, approves nothing")
        }
    }

    private static let shortHeadingMaxChars = 85
    private static let truncatedBodyHintChars = 120
    private static let longOptionLabelChars = 52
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
            if let first, plainLen <= shortHeadingMaxChars {
                heading = first
                body = mainLines.count > 1 ? mainLines[1] : nil
                extraLines = Array(mainLines.dropFirst(2))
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

    static func whyPreview(_ call: PersonCall, parsed: StoryDeckQuestion? = nil) -> String? {
        let info = parsed ?? parseQuestion(call)
        let pickDetail = pickOption(call)?.detail?.trimmingCharacters(in: .whitespacesAndNewlines).nonEmptyOrNil
        let candidate =
            pickDetail
            ?? info.inlinePick
            ?? call.context?.trimmingCharacters(in: .whitespacesAndNewlines).nonEmptyOrNil
            ?? call.brief?.shows.trimmingCharacters(in: .whitespacesAndNewlines).nonEmptyOrNil
            ?? info.inlineAgainst
            ?? call.against?.trimmingCharacters(in: .whitespacesAndNewlines).nonEmptyOrNil
            ?? info.extraLines.first
        return candidate.map(plainText)?.nonEmptyOrNil
    }

    static func hasWhyContent(_ call: PersonCall, parsed: StoryDeckQuestion? = nil) -> Bool {
        let info = parsed ?? parseQuestion(call)
        if let context = call.context, !context.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return true }
        if let against = call.against, !against.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return true }
        if let action = call.action, !action.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return true }
        if call.brief != nil { return true }
        if !(call.evidence ?? []).isEmpty { return true }
        if info.inlinePick != nil || info.inlineAgainst != nil || !info.extraLines.isEmpty { return true }
        if let body = info.body, plainText(body).count > truncatedBodyHintChars { return true }
        if info.heading != nil, info.body != nil, call.kind != .look, !call.options.isEmpty { return true }
        return call.options.contains { option in
            !(option.detail?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
                || option.label.count > longOptionLabelChars
        }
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
}

extension String {
    fileprivate var nonEmptyOrNil: String? {
        let trimmed = trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}
